import Combine
import GameController
import SwiftUI
import UIKit

/// Only the numeric label observes pinch updates, not the session overlay and video view.
@MainActor
final class ZoomBadgeState: ObservableObject {
    @Published var scale: CGFloat = 1
}

/// Lets SwiftUI controls reach the UIKit screen view (zoom reset, wheels, keyboard focus).
@MainActor
final class ScreenController: ObservableObject {
    @Published var zoomed = false
    @Published var capturingMouse = false
    let zoomBadge = ZoomBadgeState()
    weak var view: RemoteScreenView?

    func resetZoom() { view?.resetZoom() }
    func startMouseLock() { view?.startMouseLock() }
    /// Before wheel steps: in direct mode the host cursor goes to the last tapped spot so
    /// Windows scrolls the pane under the finger, not wherever the mouse was.
    func prepareWheel() { view?.prepareWheel() }
    /// Pan wheel: `nx`, `ny` in -1…1 (stick deflection), `dt` seconds since the last step.
    func panStep(nx: CGFloat, ny: CGFloat, dt: CGFloat) { view?.panByWheel(nx: nx, ny: ny, dt: dt) }
    /// Pan wheel let go.
    func panEnded() { view?.panWheelEnded() }
    /// Sends a trackpad tap that is still waiting for a possible double tap.
    func flushPendingTap() { view?.flushPendingTap() }
    /// The picture is about to change (another monitor): drop any gesture in progress.
    func cancelInput() { view?.cancelInput() }
    /// Gives the hardware keyboard back to the remote screen.
    func focusScreen() { _ = view?.becomeFirstResponder() }
}

/// The remote desktop: video, host cursor, and all touch / pencil / trackpad / keyboard input.
/// Finger gestures run through the state machines shared with Android (TouchGestureLogic):
///
/// Trackpad mode: 1-finger move = pointer with acceleration (no glide), tap = left click,
/// double tap = double click, tap then press and drag = left drag, hold 0.35 s and lift = right
/// click, 2-finger tap = right click, 2-finger parallel drag = scroll, pinch = local zoom,
/// 3-finger tap = key bar.
///
/// Direct mode: tap = left click at the finger, drag = left drag (auto-pans at the edges),
/// hold and lift / 2-finger tap = right click, 2-finger parallel drag = scroll, pinch = zoom,
/// 3-finger tap = key bar. Direct mode sends mouse and wheel input on all displays.
final class RemoteScreenView: UIView {
    // Inputs from SwiftUI.
    var streamSize = CGSize(width: 1920, height: 1080) { didSet { if streamSize != oldValue { relayout() } } }
    var monitorSize: CGSize?
    var touchMode: TouchMode = .trackpad {
        didSet {
            guard touchMode != oldValue else { return }
            stopScrollMomentum()
            cancelGesture()
            trackpad.cancelPendingTap()
            relayout()
        }
    }
    var cursorGlyph: CursorGlyph? { didSet { updateCursor() } }
    var cursorVisible = true { didSet { if cursorVisible != oldValue { updateCursor() } } }
    var cursorMetaKind = 0
    var toggleKeyboardHandler: () -> Void = {}
    /// After a gesture's click went out: armed key bar modifiers come up.
    var releaseModifiersHandler: () -> Void = {}
    /// True for a modifier scan code the key bar holds down on the computer.
    var latchedModifier: (Int) -> Bool = { _ in false }
    /// Restarts the toolbar's idle timer.
    var onScreenInteraction: () -> Void = {}
    /// Shows a brief toast when Apple Pencil double-tap toggles eraser mode.
    var onToast: (String) -> Void = { _ in }
    /// Top area covered by the open key bar (points), for IME lift calculation.
    var topCoveredInset: CGFloat = 0 { didSet { if topCoveredInset != oldValue { setNeedsLayout() } } }
    /// Keyboard frame in the screen's coordinate space.
    var keyboardFrame: CGRect? { didSet { if keyboardFrame != oldValue { setNeedsLayout() } } }
    var isActive = false
    var inputEnabled = false { didSet { if oldValue && !inputEnabled { cancelInput() } } }
    weak var modifiers: KeyModifiers?
    weak var controller: ScreenController?

    private let bridge = RcBridge.shared
    private let video: VideoPipeline
    private weak var model: AppModel?
    private let cursorLayer = CALayer()
    private var hostCursorObservation: AnyCancellable?
    private var hostCursorPosition: CGPoint?

    private var canSendInput: Bool {
        inputEnabled && model?.canSendSessionInput == true && UIApplication.shared.applicationState == .active
    }

    private weak var mouseLock: MouseLockController?
    var canCaptureMouse: Bool {
        canSendInput && isActive && video.isHost(self) && window?.isKeyWindow == true
    }

    func mouseLockText(_ zh: String, _ en: String) -> String { model?.tr(zh, en) ?? en }

    func noteLockedMouseInteraction() {
        if pendingWin != nil { pendingWinUsed = true }
    }

    func reportLockUnavailable() {
        onToast(mouseLockText("请让本应用独占 iPad 全屏后再锁定鼠标。", "Use the app full screen on iPad to lock the mouse."))
    }

    func startMouseLock() {
        guard canCaptureMouse, mouseLock == nil, let model, let window,
              let presenter = window.rootViewController, presenter.presentedViewController == nil else { return }
        guard let mouse = GCMouse.current ?? GCMouse.mice().first, mouse.mouseInput != nil else {
            onToast(mouseLockText("请先连接支持相对移动的外接鼠标。", "Connect a mouse that supports relative movement first."))
            return
        }
        guard let scene = window.windowScene, scene.pointerLockState != nil, !AppModel.isWindowed(scene) else {
            reportLockUnavailable()
            return
        }
        cancelInput()
        modifiers?.releaseAll()
        let token = model.sessionGeneration
        let lock = MouseLockController(screen: self, mouse: mouse) { [weak model] in
            model?.matchesSessionToken(token) == true
        }
        mouseLock = lock
        controller?.capturingMouse = true
        lock.didFinish = { [weak self, weak model] in
            guard let self else { return }
            self.mouseLock = nil
            if model?.matchesSessionToken(token) == true {
                self.releaseHardwareKeys()
            } else {
                self.stopKeyRepeat()
                self.heldKeys.removeAll()
                self.pendingWin = nil
            }
            self.controller?.capturingMouse = false
            self.updateCursor()
        }
        updateCursor()
        presenter.present(lock, animated: false)
    }

    // Local view of the picture.
    private var zoom: CGFloat = 1
    private var pan = CGPoint.zero
    /// The exact pan used by the video frame, including IME lift.
    private var drawPan = CGPoint.zero
    private var cursorNorm = CGPoint(x: 0.5, y: 0.5)
    private var lastTapNorm = CGPoint(x: 0.5, y: 0.5)
    private var pendingDirectFocus: CGPoint?
    private let pencilIndicator = PencilHoverIndicator()
    private var hoverStream = PencilHoverStream()
    private var hoverFrame: CGRect? { hoverStream.latest?.frame }
    private var hoverTick: CADisplayLink?
    private var pencilEraserMode = false
    private var pencilStrokeFlags = 0
    private var lastPenNorm = CGPoint(x: 0.5, y: 0.5)

    // Tuning in points (Android uses the same numbers in dp).
    private let touchSlop: CGFloat = 8
    private let dragMicroSlop: CGFloat = 6
    private let pinchSlop: CGFloat = 18
    private let doubleTapMaxDist: CGFloat = 44
    private let autoPanMargin: CGFloat = 28

    private enum Route { case none, trackpad, direct }

    private var active: [UITouch] = []
    private var route = Route.none
    private var lastMouseSentMs: Double = 0
    private var lastSentMouseNorm: CGPoint?
    private var lastPanMouseMs: Double = 0
    private var longPressTimer: Timer?
    private var pendingTapTimer: Timer?
    private var edgeTimer: Timer?
    private var scrollMomentum = ScrollMomentumEngine()
    private var scrollMomentumTimer: Timer?
    private var lastMomentumTickMs: Double = 0
    private var directCursorFadeTimer: Timer?
    private var showTransientDirectCursor = false
    private var isDirectDragStreaming = false
    private var dragPos = CGPoint.zero
    /// A mouse button went down during the current gesture.
    private var pressedInGesture = false
    private lazy var trackpad = TrackpadGestureController(
        touchSlop: touchSlop,
        dragMicroSlopPx: dragMicroSlop,
        doubleTapMaxDistPx: doubleTapMaxDist,
        pinchSlopPx: pinchSlop,
        callbacks: self
    )
    private lazy var direct = DirectGestureController(touchSlop: touchSlop, pinchSlopPx: pinchSlop, callbacks: self)

    // Apple Pencil and iPad trackpad / mouse.
    private var penTouch: UITouch?
    private var pointerTouch: UITouch?
    /// Further pointer touches UIKit may start for a second button while one is held.
    private var extraPointerTouches: [UITouch] = []
    /// Host mouse buttons (0 left, 1 right, 2 middle, 3 X1, 4 X2) held by the iPad pointer.
    private var pointerButtons = Set<Int>()
    private var scrollRemainder = CGPoint.zero
    /// Last iPad pointer position in the view, for panning at the edges while zoomed.
    private var pointerPos = CGPoint.zero
    private var pointerHovering = false
    private var pointerEdgeTimer: Timer?
    private var pointerInteraction: UIPointerInteraction?
    /// The iPad's own pointer is hidden while the host cursor is drawn (trackpad mode).
    private var systemPointerHidden = false

    // Fallback arrow while the host has sent no cursor shape (Android's CursorAndRippleOverlay).
    private let fallbackCursorLayer = CALayer()
    private let fallbackCursorOutline = CAShapeLayer()
    private let fallbackCursorFill = CAShapeLayer()
    private var fallbackCursorSide: CGFloat = 0

    // Hardware keyboard.
    /// Scan codes whose key down went to the computer from the hardware keyboard.
    private var heldKeys = Set<Int>()
    /// Cmd (sent as Win) is held back: iPadOS keeps Cmd+Tab, Cmd+Space, Cmd+H for itself, so
    /// Win goes down only with the next key, or as one tap when Cmd is let go on its own.
    /// Not for a Mac host, where Cmd is sent as Ctrl (the Mac's ⌘) and a lone ⌘ does nothing.
    private var pendingWin: Int?
    /// Something else happened while Cmd was held back: letting it go is then not a Win tap.
    private var pendingWinUsed = false
    private var keyRepeatTimer: Timer?
    private var repeatingScan = 0

    // Framing the window the session was opened on (Android's applyInitialWindowFocus).
    private var windowTarget: WindowFocusTarget?
    private var focusMonitor = 0
    /// Set once the person touches the screen or moves the view; window updates then no
    /// longer re-frame it. Reset when the window or the monitor changes.
    private var userAdjustedViewport = false
    private var lastFocusInputs: FocusInputs?

    private var feedbackPrefs: FeedbackPrefs { model?.feedbackPrefs ?? .defaults }

    private var activeGestureHapticLevel: HapticLevel {
        let isDirect = route == .direct || (route == .none && touchMode == .direct)
        return isDirect ? feedbackPrefs.directHaptic : feedbackPrefs.trackpadHaptic
    }

    init(video: VideoPipeline, model: AppModel) {
        self.video = video
        self.model = model
        super.init(frame: .zero)
        backgroundColor = .black
        isMultipleTouchEnabled = true

        cursorLayer.magnificationFilter = .linear
        cursorLayer.isHidden = true
        cursorLayer.shadowColor = UIColor.black.cgColor
        cursorLayer.shadowOpacity = 0.25
        cursorLayer.shadowRadius = 1
        cursorLayer.shadowOffset = .zero
        layer.addSublayer(cursorLayer)

        fallbackCursorOutline.fillColor = nil
        fallbackCursorOutline.strokeColor = UIColor(red: 0x0D / 255, green: 0x0D / 255, blue: 0x12 / 255, alpha: 0xCC / 255).cgColor
        fallbackCursorOutline.lineWidth = 2.6
        fallbackCursorOutline.lineJoin = .round
        fallbackCursorFill.fillColor = UIColor.white.cgColor
        fallbackCursorFill.strokeColor = nil
        fallbackCursorLayer.addSublayer(fallbackCursorOutline)
        fallbackCursorLayer.addSublayer(fallbackCursorFill)
        fallbackCursorLayer.isHidden = true
        layer.addSublayer(fallbackCursorLayer)
        layer.addSublayer(pencilIndicator.layer)

        // Cursor updates can arrive every frame. Update the layer without invalidating SwiftUI.
        hostCursorObservation = model.hostCursor.$position.sink { [weak self] position in
            guard let self else { return }
            self.hostCursorPosition = position
            self.updateCursor()
        }

        // The remote desktop is one element that takes touches directly under VoiceOver, and
        // video (not UI) under Smart Invert.
        isAccessibilityElement = true
        accessibilityLabel = "远程桌面"
        accessibilityTraits.insert(.allowsDirectInteraction)
        accessibilityIgnoresInvertColors = true

        NotificationCenter.default.addObserver(
            self, selector: #selector(appWillLeave), name: UIApplication.didEnterBackgroundNotification, object: nil
        )
        NotificationCenter.default.addObserver(
            self, selector: #selector(appWillResignActive), name: UIApplication.willResignActiveNotification, object: nil
        )

        // Trackpad and mouse only: an Apple Pencil hovering above the screen is not the mouse.
        let hover = UIHoverGestureRecognizer(target: self, action: #selector(onHover(_:)))
        hover.allowedTouchTypes = [NSNumber(value: UITouch.TouchType.indirectPointer.rawValue)]
        addGestureRecognizer(hover)
        let pencilHover = UIHoverGestureRecognizer(target: self, action: #selector(onPencilHover(_:)))
        pencilHover.allowedTouchTypes = [NSNumber(value: UITouch.TouchType.pencil.rawValue)]
        addGestureRecognizer(pencilHover)
        let scroll = UIPanGestureRecognizer(target: self, action: #selector(onScroll(_:)))
        scroll.allowedScrollTypesMask = .all
        scroll.maximumNumberOfTouches = 0 // trackpad / mouse wheel only, never fingers
        addGestureRecognizer(scroll)

        let pencilInteraction = UIPencilInteraction()
        pencilInteraction.delegate = self
        addInteraction(pencilInteraction)

        let pointer = UIPointerInteraction(delegate: self)
        addInteraction(pointer)
        pointerInteraction = pointer
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    /// Going to the background: a held-back tap must not click later, nothing stays pressed.
    @objc private func appWillLeave() {
        cancelInput()
    }

    /// Spotlight or a system alert can interrupt input without ending the UIKit touches.
    @objc private func appWillResignActive() {
        cancelInput()
    }

    deinit {
        NotificationCenter.default.removeObserver(self)
        longPressTimer?.invalidate()
        pendingTapTimer?.invalidate()
        edgeTimer?.invalidate()
        scrollMomentumTimer?.invalidate()
        directCursorFadeTimer?.invalidate()
        pointerEdgeTimer?.invalidate()
        keyRepeatTimer?.invalidate()
    }

    // MARK: - Layout

    override func layoutSubviews() {
        super.layoutSubviews()
        applyWindowFocusIfNeeded()
        relayout()
    }

    private var container: CGSize { bounds.size }

    private var hasTypingOverlay: Bool { topCoveredInset > 0 || keyboardFrame != nil }

    private var bottomCoveredInset: CGFloat {
        guard let keyboardFrame, let window else { return 0 }
        let localFrame = window.screen.coordinateSpace.convert(keyboardFrame, to: self)
        return ImeLift.bottomOcclusion(keyboard: localFrame, bounds: bounds)
    }

    private func relayout() {
        pan = ViewMapping.clampPan(pan, scale: zoom, container: container, stream: streamSize)
        let focus = touchMode == .direct ? lastTapNorm : cursorNorm
        let lift = ImeLift.compute(
            focusNorm: focus,
            container: container,
            stream: streamSize,
            scale: zoom,
            pan: pan,
            topCovered: topCoveredInset,
            bottomCovered: bottomCoveredInset
        )
        drawPan = CGPoint(x: pan.x, y: pan.y + lift)
        if let hoverFrame, hoverFrame != hoverVideoFrame { endPencilHover() }
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        if isActive, model?.layer == .fullscreen, video.isHost(self) {
            // The hub preview shares the video layer; take it back only while fullscreen is active.
            if video.displayLayer.superlayer !== layer {
                layer.insertSublayer(video.displayLayer, at: 0)
            }
            if let f = ViewMapping.videoFrame(container: container, stream: streamSize, scale: zoom, pan: drawPan) {
                video.displayLayer.frame = f
            }
            video.displayLayer.cornerRadius = 0
        }
        CATransaction.commit()
        updateCursor()
        let z = zoom > 1.02
        if controller?.zoomed != z { controller?.zoomed = z }
        let badgeScale = (zoom * 10).rounded() / 10
        if let badge = controller?.zoomBadge, badge.scale != badgeScale {
            badge.scale = badgeScale
        }
    }

    func resetZoom() {
        userAdjustedViewport = true
        zoom = 1
        pan = .zero
        relayout()
    }

    // MARK: - Window framing

    /// The window the session shows, from AppModel.activeWindow.
    struct WindowFocusTarget: Equatable {
        var hwnd: UInt64
        /// Bounds on its monitor as fractions 0…1.
        var bounds: CGRect
        var monitor: Int
        /// The monitor's size in pixels, when known.
        var monitorSize: CGSize?
    }

    private struct FocusInputs: Equatable {
        var target: WindowFocusTarget?
        var currentMonitor: Int
        var container: CGSize
        var stream: CGSize
    }

    /// Entering fullscreen from a window card zooms and pans to that window and puts the cursor
    /// in its middle; window updates re-frame it until the screen is touched (as on Android).
    func setWindowFocus(_ target: WindowFocusTarget?, currentMonitor: Int) {
        if target?.hwnd != windowTarget?.hwnd || currentMonitor != focusMonitor {
            endPencilHover()
            userAdjustedViewport = false
        }
        if target?.hwnd != windowTarget?.hwnd {
            if let t = target, Self.hasBounds(t.bounds) {
                cursorNorm = CGPoint(x: ViewMapping.clamp01(t.bounds.midX), y: ViewMapping.clamp01(t.bounds.midY))
            } else {
                cursorNorm = CGPoint(x: 0.5, y: 0.5)
            }
            updateCursor()
        }
        windowTarget = target
        focusMonitor = currentMonitor
        applyWindowFocusIfNeeded()
    }

    private static func hasBounds(_ r: CGRect) -> Bool { r.width > 0.02 && r.height > 0.02 }

    private func applyWindowFocusIfNeeded() {
        guard container.width > 0, container.height > 0 else { return }
        let inputs = FocusInputs(
            target: windowTarget,
            currentMonitor: focusMonitor,
            container: container,
            stream: streamSize
        )
        guard inputs != lastFocusInputs else { return }
        lastFocusInputs = inputs
        guard !userAdjustedViewport else { return }
        // No window, a window without bounds, on another monitor, or a virtual display (whose
        // picture is not the window's monitor): the whole picture.
        guard let win = windowTarget, Self.hasBounds(win.bounds), win.monitor == focusMonitor else {
            if zoom != 1 || pan != .zero {
                zoom = 1
                pan = .zero
                relayout()
            }
            return
        }
        // The monitor's own size frames the window before the new monitor's first frame.
        var frameSize = streamSize
        if let m = win.monitorSize, m.width > 0, m.height > 0 { frameSize = m }
        guard let focus = ViewMapping.windowAutoFocus(window: win.bounds, container: container, stream: frameSize) else { return }
        zoom = focus.scale
        pan = focus.pan
        cursorNorm = CGPoint(x: ViewMapping.clamp01(win.bounds.midX), y: ViewMapping.clamp01(win.bounds.midY))
        relayout()
    }

    func prepareWheel() {
        guard canSendInput else { return }
        stopScrollMomentum()
        trackpad.flushPendingTap()
        if touchMode == .direct { bridge.mouseMove(lastTapNorm.x, lastTapNorm.y) }
    }

    private func toStream(_ p: CGPoint) -> CGPoint? {
        ViewMapping.screenToStream(p, container: container, stream: streamSize, scale: zoom, pan: drawPan)
    }

    private func toScreen(_ n: CGPoint) -> CGPoint? {
        ViewMapping.streamToScreen(n, container: container, stream: streamSize, scale: zoom, pan: drawPan)
    }

    private func updateCursor() {
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        defer { CATransaction.commit() }
        // Local input draws immediately, without waiting for a round trip to the host.
        // Direct mode keeps the system pointer and may also show the actual host cursor or a
        // transient local cursor while dragging / holding / over an interactive handle.
        let useLocalTrackpadCursor = touchMode == .trackpad && (route == .trackpad || pointerHovering || pointerTouch != nil)
        let useTransientDirectCursor = touchMode == .direct && cursorVisible && (
            (route == .direct && (direct.leftButtonDown || direct.mode == .hold)) ||
            (showTransientDirectCursor && (cursorMetaKind == 1 || cursorMetaKind == 2))
        )
        let position: CGPoint?
        if let hostCursorPosition, !useLocalTrackpadCursor, !useTransientDirectCursor {
            position = hostCursorPosition
        } else if (touchMode == .trackpad && (cursorVisible || hostCursorPosition != nil)) || useTransientDirectCursor {
            position = cursorNorm
        } else {
            position = nil
        }
        let hideSystemPointer = touchMode == .trackpad && position != nil
        if hideSystemPointer != systemPointerHidden {
            systemPointerHidden = hideSystemPointer
            pointerInteraction?.invalidate()
        }
        guard mouseLock == nil, hoverFrame == nil, let position, let pos = toScreen(position) else {
            cursorLayer.isHidden = true
            fallbackCursorLayer.isHidden = true
            return
        }
        // The host draws the cursor at its display size (bigger than the bitmap on high-DPI
        // monitors); drawn at that size times view points per host pixel, it is as large as on the PC.
        var s = ViewMapping.hostToScreenScale(container: container, stream: streamSize, monitor: monitorSize, zoom: zoom)
        guard let g = cursorGlyph else {
            cursorLayer.isHidden = true
            showFallbackCursor(at: pos, hostScale: s)
            return
        }
        fallbackCursorLayer.isHidden = true
        let longest = CGFloat(max(g.displayWidth, g.displayHeight)) * s
        if longest < 16 { s *= 16 / max(longest, 0.01) }
        let drawW = CGFloat(g.displayWidth) * s
        let drawH = CGFloat(g.displayHeight) * s
        let hotScaleX = drawW / CGFloat(max(g.width, 1))
        let hotScaleY = drawH / CGFloat(max(g.height, 1))
        cursorLayer.contents = g.image
        cursorLayer.frame = CGRect(
            x: pos.x - CGFloat(g.hotX) * hotScaleX,
            y: pos.y - CGFloat(g.hotY) * hotScaleY,
            width: drawW,
            height: drawH
        )
        cursorLayer.isHidden = false
    }

    /// No shape from the host yet: a white Windows arrow with a dark rim, about 17 host pixels
    /// tall (the path is 1.12 × side), never smaller than 60 % of a 16 pt cursor box.
    private func showFallbackCursor(at pos: CGPoint, hostScale: CGFloat) {
        let side = max(17 * hostScale, 16 * 0.6) / 1.12
        if abs(side - fallbackCursorSide) > 0.01 {
            fallbackCursorSide = side
            let path = Self.arrowPath(side: side)
            fallbackCursorOutline.path = path
            fallbackCursorFill.path = path
        }
        // A zero-size layer at the hotspot; the arrow paths start at its origin.
        fallbackCursorLayer.frame = CGRect(origin: pos, size: .zero)
        fallbackCursorLayer.isHidden = false
    }

    private static func arrowPath(side s: CGFloat) -> CGPath {
        let p = CGMutablePath()
        p.move(to: .zero)
        p.addLine(to: CGPoint(x: 0, y: s))
        p.addLine(to: CGPoint(x: s * 0.28, y: s * 0.74))
        p.addLine(to: CGPoint(x: s * 0.50, y: s * 1.12))
        p.addLine(to: CGPoint(x: s * 0.66, y: s * 1.04))
        p.addLine(to: CGPoint(x: s * 0.44, y: s * 0.66))
        p.addLine(to: CGPoint(x: s * 0.76, y: s * 0.62))
        p.closeSubpath()
        return p
    }

    /// White = left click, yellow = right click or long press reached (as on Android).
    private func ripple(at p: CGPoint, right: Bool) {
        let color = right ? UIColor.systemYellow : UIColor.white
        let ring = CAShapeLayer()
        ring.path = UIBezierPath(ovalIn: CGRect(x: -22, y: -22, width: 44, height: 44)).cgPath
        ring.position = p
        ring.fillColor = color.withAlphaComponent(0.18).cgColor
        ring.strokeColor = color.withAlphaComponent(0.9).cgColor
        ring.lineWidth = 2
        layer.addSublayer(ring)
        let scale = CABasicAnimation(keyPath: "transform.scale")
        scale.fromValue = 0.45
        scale.toValue = 1
        let fade = CABasicAnimation(keyPath: "opacity")
        fade.fromValue = 0.9
        fade.toValue = 0
        let group = CAAnimationGroup()
        group.animations = [scale, fade]
        group.duration = 0.35
        group.timingFunction = CAMediaTimingFunction(name: .easeOut)
        ring.opacity = 0
        CATransaction.begin()
        CATransaction.setCompletionBlock { ring.removeFromSuperlayer() }
        ring.add(group, forKey: "ripple")
        CATransaction.commit()
    }

    // MARK: - Shared helpers

    private static func nowMs() -> Double { CACurrentMediaTime() * 1000 }

    private static func nowMsInt() -> Int64 { Int64(nowMs()) }

    private func points() -> [CGPoint] { active.map { $0.location(in: self) } }

    private func mouseMoveThrottled(_ n: CGPoint, force: Bool = false) {
        let now = Self.nowMs()
        if !force, let last = lastSentMouseNorm,
           abs(last.x - n.x) < 0.00001, abs(last.y - n.y) < 0.00001 {
            return
        }
        if force || now - lastMouseSentMs >= 7 {
            bridge.mouseMove(n.x, n.y)
            lastMouseSentMs = now
            lastSentMouseNorm = n
        }
    }

    /// Moves the trackpad cursor by a finger delta with the acceleration curve.
    private func moveCursorBy(_ dx: CGFloat, _ dy: CGFloat, dtMs: CGFloat, force: Bool) {
        let sw = max(streamSize.width, 1)
        let sh = max(streamSize.height, 1)
        let fitted = ViewMapping.fittedSize(container: container, stream: streamSize) ?? container
        let effW = max(fitted.width * zoom, 1)
        let effH = max(fitted.height * zoom, 1)
        let speed = hypot(dx, dy) / max(dtMs, 1)
        let gain = TrackpadCurve.gain(speed: speed, overInteractive: cursorMetaKind == 1 || cursorMetaKind == 2)
        // Same thumb travel moves the same number of host pixels on both axes.
        let hostPerPoint = min(sw / effW, sh / effH)
        let step = 1.15 * gain * hostPerPoint
        cursorNorm = CGPoint(
            x: ViewMapping.clamp01(cursorNorm.x + dx * step / sw),
            y: ViewMapping.clamp01(cursorNorm.y + dy * step / sh)
        )
        autoPanForCursor()
        mouseMoveThrottled(cursorNorm, force: force)
        if hasTypingOverlay {
            relayout()
        } else {
            updateCursor()
        }
    }

    /// Keeps the trackpad cursor inside the view while zoomed by sliding the picture.
    private func autoPanForCursor() {
        guard zoom > 1.02,
              let pos = ViewMapping.streamToScreen(cursorNorm, container: container, stream: streamSize,
                                                   scale: zoom, pan: pan) else { return }
        var next = pan
        if pos.x < autoPanMargin { next.x += autoPanMargin - pos.x }
        else if pos.x > container.width - autoPanMargin { next.x -= pos.x - (container.width - autoPanMargin) }
        if pos.y < autoPanMargin { next.y += autoPanMargin - pos.y }
        else if pos.y > container.height - autoPanMargin { next.y -= pos.y - (container.height - autoPanMargin) }
        if next != pan {
            pan = ViewMapping.clampPan(next, scale: zoom, container: container, stream: streamSize)
            relayout()
        }
    }

    private func applyPinchPan(centroid: CGPoint, prev: CGPoint?, span: CGFloat, prevSpan: CGFloat, recenterCursor: Bool) {
        userAdjustedViewport = true
        let ratio = prevSpan > 1 ? min(max(span / prevSpan, 0.75), 1.35) : 1
        let newScale = min(max(zoom * ratio, 1), 6)
        let raw = ViewMapping.pinchPan(currentPan: pan, scale: zoom, newScale: newScale, centroid: centroid,
                                       prevCentroid: prev, container: container, stream: streamSize)
        if newScale <= 1.02 {
            zoom = 1
            pan = .zero
            relayout()
            return
        }
        zoom = newScale
        pan = ViewMapping.clampPan(raw, scale: newScale, container: container, stream: streamSize)
        relayout()
        guard recenterCursor else { return }
        // A pinch that pushed the cursor off screen brings it back to the centre, so the next
        // trackpad touch does not snap the view back to the old corner.
        let cur = toScreen(cursorNorm)
        let onScreen = cur.map { bounds.contains($0) } ?? false
        if !onScreen, let c = toStream(CGPoint(x: container.width * 0.5, y: container.height * 0.5)) {
            cursorNorm = c
            bridge.mouseMove(c.x, c.y)
            if hasTypingOverlay { relayout() } else { updateCursor() }
        }
    }

    /// A direct-mode drag (or the iPad pointer) near an edge slides the zoomed picture that
    /// way, faster the closer it is. True when it moved.
    private func edgeAutoPan(_ pos: CGPoint, margin: CGFloat = 48, maxStep: CGFloat = 14) -> Bool {
        guard zoom > 1.02, container.width > 0, container.height > 0 else { return false }
        func step(_ v: CGFloat, _ size: CGFloat) -> CGFloat {
            if v < margin { return maxStep * (1 - max(v, 0) / margin) }
            if v > size - margin { return -maxStep * (1 - max(size - v, 0) / margin) }
            return 0
        }
        let d = CGPoint(x: step(pos.x, container.width), y: step(pos.y, container.height))
        guard d != .zero else { return false }
        let next = ViewMapping.clampPan(CGPoint(x: pan.x + d.x, y: pan.y + d.y), scale: zoom, container: container, stream: streamSize)
        guard next != pan else { return false }
        userAdjustedViewport = true
        pan = next
        relayout()
        return true
    }

    private func isInEdgeAutoPanZone(_ pos: CGPoint, margin: CGFloat = 48) -> Bool {
        guard zoom > 1.02, container.width > 0, container.height > 0 else { return false }
        return pos.x < margin || pos.y < margin ||
            pos.x > container.width - margin || pos.y > container.height - margin
    }

    private func mouseTo(_ p: CGPoint, force: Bool = true) {
        guard let n = toStream(p) else { return }
        // Apply a direct gesture's new typing focus after the gesture ends, and keep cursorNorm
        // in sync so switching from Direct to Trackpad starts where the finger last touched.
        pendingDirectFocus = n
        cursorNorm = n
        mouseMoveThrottled(n, force: force)
        armTransientDirectCursor()
    }

    private func armTransientDirectCursor() {
        guard touchMode == .direct else { return }
        showTransientDirectCursor = true
        directCursorFadeTimer?.invalidate()
        directCursorFadeTimer = Timer.scheduledTimer(
            timeInterval: 0.6, target: self, selector: #selector(transientDirectCursorExpired), userInfo: nil, repeats: false
        )
        updateCursor()
    }

    @objc private func transientDirectCursorExpired() {
        directCursorFadeTimer = nil
        showTransientDirectCursor = false
        updateCursor()
    }

    // MARK: - Pan wheel (bottom left, while zoomed)

    /// Slides the zoomed picture. In trackpad mode the cursor keeps its spot on this screen, so
    /// it moves across the desktop by the same amount (Android's VirtualPanJoystick).
    func panByWheel(nx: CGFloat, ny: CGFloat, dt: CGFloat) {
        guard canSendInput, zoom > 1.02, container.width > 0, container.height > 0 else { return }
        stopScrollMomentum()
        userAdjustedViewport = true
        let maxSpeed = max(container.width, container.height) * 0.92
        let dx = -nx * maxSpeed * dt
        let dy = -ny * maxSpeed * dt
        guard dx != 0 || dy != 0 else { return }
        let prev = pan
        pan = ViewMapping.clampPan(CGPoint(x: pan.x + dx, y: pan.y + dy), scale: zoom, container: container, stream: streamSize)
        let moved = CGPoint(x: pan.x - prev.x, y: pan.y - prev.y)
        if touchMode == .trackpad, let fitted = ViewMapping.fittedSize(container: container, stream: streamSize) {
            let effW = max(fitted.width * zoom, 1)
            let effH = max(fitted.height * zoom, 1)
            cursorNorm = CGPoint(
                x: ViewMapping.clamp01(cursorNorm.x - moved.x / effW),
                y: ViewMapping.clamp01(cursorNorm.y - moved.y / effH)
            )
            let now = Self.nowMs()
            if now - lastPanMouseMs >= 16 {
                bridge.mouseMove(cursorNorm.x, cursorNorm.y)
                lastPanMouseMs = now
            }
        }
        relayout()
    }

    func panWheelEnded() {
        guard canSendInput else { return }
        // The last position that throttling may have skipped.
        if touchMode == .trackpad { bridge.mouseMove(cursorNorm.x, cursorNorm.y) }
    }

    // MARK: - UIKit touches

    override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent?) {
        endPencilHover()
        guard canSendInput else { return }
        let brakedMomentum = stopScrollMomentum()
        onScreenInteraction()
        // From now on window updates leave the view where the person puts it.
        userAdjustedViewport = true
        if pendingWin != nil { pendingWinUsed = true }
        // Apple Pencil first: when it lands together with fingers it owns the gesture.
        for t in touches where t.type == .pencil {
            penBegan(t)
        }
        var added = false
        for t in touches where t.type != .pencil {
            if t.type == .indirectPointer {
                pointerBegan(t, event: event)
            } else if penTouch == nil {
                active.append(t)
                added = true
            }
            // While the pen is down a palm or finger is ignored, as on Android.
        }
        guard added else { return }
        if route == .none {
            beginGesture(brakedMomentum: brakedMomentum)
            // Fingers that land together arrive in one call: the state machine must see them
            // all, or a two-finger tap reads as a one-finger tap.
            if active.count > 1 { updateGesture() }
        } else {
            updateGesture()
        }
    }

    override func touchesMoved(_ touches: Set<UITouch>, with event: UIEvent?) {
        guard canSendInput else { return }
        onScreenInteraction()
        var moved = false
        for t in touches {
            if t === penTouch {
                // Apple Pencil samples at up to 240 Hz; send every sample, not one per frame.
                let samples = event?.coalescedTouches(for: t) ?? []
                if samples.isEmpty {
                    penMoved(t)
                } else {
                    for sample in samples { penMoved(sample) }
                }
            } else if isPointerTouch(t) {
                pointerMoved(t, event: event)
            } else if active.contains(where: { $0 === t }) {
                moved = true
            }
        }
        if moved && route != .none { updateGesture() }
    }

    override func touchesEnded(_ touches: Set<UITouch>, with event: UIEvent?) {
        lifted(touches, event: event, cancelled: false)
    }

    override func touchesCancelled(_ touches: Set<UITouch>, with event: UIEvent?) {
        lifted(touches, event: event, cancelled: true)
    }

    private func lifted(_ touches: Set<UITouch>, event: UIEvent?, cancelled: Bool) {
        guard canSendInput else {
            cancelInput()
            return
        }
        onScreenInteraction()
        var fingerLifted = false
        for t in touches {
            if t === penTouch {
                penEnded(t, cancelled: cancelled)
            } else if isPointerTouch(t) {
                if cancelled { releasePointer() } else { pointerLifted(t, event: event) }
            } else if let i = active.firstIndex(where: { $0 === t }) {
                active.remove(at: i)
                fingerLifted = true
            }
        }
        guard fingerLifted, route != .none else { return }
        if cancelled {
            // The system took the touches (a notification, a system gesture): nothing stays held.
            cancelGesture()
            return
        }
        updateGesture()
    }

    private func beginGesture(brakedMomentum: Bool) {
        guard let first = active.first else { return }
        let pos = first.location(in: self)
        let now = Self.nowMsInt()
        if touchMode == .direct {
            let inVideo = ViewMapping.videoFrame(
                container: container, stream: streamSize, scale: zoom, pan: drawPan
            )?.contains(pos) ?? false
            let suppressTap = brakedMomentum || !inVideo
            if suppressTap {
                trackpad.cancelPendingTap()
            } else {
                trackpad.flushPendingTap()
            }
            route = .direct
            direct.onFirstDown(pos: pos, nowMs: now, suppressTap: suppressTap)
            scheduleLongPress(direct.longPressRemainingMs(nowMs: now))
        } else {
            route = .trackpad
            trackpad.onFirstDown(pos: pos, nowMs: now, suppressTap: brakedMomentum)
            scheduleLongPress(trackpad.longPressRemainingMs(nowMs: now))
        }
    }

    /// Feeds the fingers still down to the state machine; ends the gesture when none are left.
    private func updateGesture() {
        let now = Self.nowMsInt()
        let pressed = points()
        switch route {
        case .trackpad:
            if trackpad.onPointerUpdate(pressed: pressed, nowMs: now) { endGesture() }
        case .direct:
            if direct.onPointerUpdate(pressed: pressed, nowMs: now) { endGesture() }
        case .none:
            break
        }
    }

    private func endGesture() {
        longPressTimer?.invalidate()
        longPressTimer = nil
        stopEdgeTimer()
        isDirectDragStreaming = false
        route = .none
        updateCursor()
        if let focus = pendingDirectFocus {
            pendingDirectFocus = nil
            lastTapNorm = focus
            if hasTypingOverlay { relayout() }
        }
        // A press that ended any way (also a drag turned into a pinch) was the click armed
        // modifiers were waiting for.
        if pressedInGesture {
            pressedInGesture = false
            releaseModifiersHandler()
        }
    }

    func flushPendingTap() {
        stopScrollMomentum()
        guard canSendInput else {
            trackpad.cancelPendingTap()
            return
        }
        trackpad.flushPendingTap()
    }

    /// The picture changes or the view goes away: every gesture, pen stroke, pointer button and
    /// hardware key in progress ends.
    func cancelInput() {
        mouseLock?.stop()
        endPencilHover()
        stopScrollMomentum()
        directCursorFadeTimer?.invalidate()
        directCursorFadeTimer = nil
        showTransientDirectCursor = false
        cancelGesture()
        trackpad.cancelPendingTap()
        finishPenStroke(at: lastPenNorm, tilt: (0, 0), cancelled: true)
        releasePointer()
        releaseHardwareKeys()
    }

    private func cancelGesture() {
        pendingDirectFocus = nil
        switch route {
        case .trackpad: trackpad.onGestureFinally()
        case .direct: direct.onGestureFinally()
        case .none: break
        }
        active.removeAll()
        endGesture()
    }

    private func scheduleLongPress(_ remainingMs: Int64?) {
        longPressTimer?.invalidate()
        longPressTimer = nil
        guard let ms = remainingMs else { return }
        // Timers use target / selector so their callbacks run as plain main-thread methods.
        longPressTimer = Timer.scheduledTimer(
            timeInterval: Double(ms) / 1000, target: self, selector: #selector(longPressFired), userInfo: nil, repeats: false
        )
    }

    @objc private func longPressFired() {
        longPressTimer = nil
        guard canSendInput else { return }
        switch route {
        case .trackpad: trackpad.onLongPressTimeout()
        case .direct: direct.onLongPressTimeout()
        default: break
        }
    }

    @objc private func pendingTapFired(_ timer: Timer) {
        pendingTapTimer = nil
        guard canSendInput else {
            trackpad.cancelPendingTap()
            return
        }
        guard let token = timer.userInfo as? Int64 else { return }
        trackpad.onPendingTapTimeout(token: token)
    }

    private func syncEdgeTimer() {
        if isInEdgeAutoPanZone(dragPos) {
            if edgeTimer == nil {
                edgeTimer = Timer.scheduledTimer(
                    timeInterval: 0.016, target: self, selector: #selector(edgeTick), userInfo: nil, repeats: true
                )
            }
        } else {
            stopEdgeTimer()
        }
    }

    private func stopEdgeTimer() {
        edgeTimer?.invalidate()
        edgeTimer = nil
    }

    @objc private func edgeTick() {
        guard canSendInput else {
            stopEdgeTimer()
            return
        }
        if edgeAutoPan(dragPos) {
            mouseTo(dragPos, force: false)
        } else {
            stopEdgeTimer()
        }
    }

    private func startScrollMomentum(vx: CGFloat, vy: CGFloat) {
        stopScrollMomentum()
        guard canSendInput else { return }
        scrollMomentum.start(vx: vx, vy: vy)
        guard scrollMomentum.isActive else { return }
        lastMomentumTickMs = Self.nowMs()
        scrollMomentumTimer = Timer.scheduledTimer(
            timeInterval: 0.016, target: self, selector: #selector(scrollMomentumTick), userInfo: nil, repeats: true
        )
    }

    @discardableResult
    private func stopScrollMomentum() -> Bool {
        let wasActive = scrollMomentum.isActive
        scrollMomentumTimer?.invalidate()
        scrollMomentumTimer = nil
        scrollMomentum.stop()
        return wasActive
    }

    @objc private func scrollMomentumTick() {
        guard canSendInput else {
            stopScrollMomentum()
            return
        }
        let now = Self.nowMs()
        let dt = CGFloat(max(now - lastMomentumTickMs, 1))
        lastMomentumTickMs = now
        let keepGoing = scrollMomentum.step(dtMs: dt) { [weak self] delta, horizontal in
            self?.bridge.wheel(delta, horizontal: horizontal)
        }
        if !keepGoing {
            stopScrollMomentum()
        }
    }

    // MARK: - Apple Pencil (pen input with pressure, tilt, and double-tap eraser toggle)

    private var hoverVideoFrame: CGRect? {
        ViewMapping.videoFrame(container: container, stream: streamSize, scale: zoom, pan: drawPan)
    }

    private var canHover: Bool {
        guard canSendInput, isActive, window != nil, video.isHost(self), penTouch == nil,
              route == .none, pointerTouch == nil, pointerButtons.isEmpty else { return false }
        if #available(iOS 17.5, *) { return UIPencilInteraction.prefersHoverToolPreview }
        return true
    }

    @objc private func onPencilHover(_ gesture: UIHoverGestureRecognizer) {
        let point = gesture.location(in: self)
        guard gesture.state == .began || gesture.state == .changed,
              canHover, bounds.contains(point), let frame = hoverVideoFrame else {
            endPencilHover()
            return
        }
        var altitude: CGFloat = .pi / 2, azimuth: CGFloat = 0
        if #available(iOS 16.4, *) {
            altitude = gesture.altitudeAngle
            azimuth = gesture.azimuthAngle(in: self)
        }
        let distance: CGFloat
        if #available(iOS 16.1, *) {
            distance = gesture.zOffset
        } else {
            distance = 0
        }
        guard let sample = PencilHoverSample(point: point, frame: frame, altitude: altitude, azimuth: azimuth, distance: distance) else {
            endPencilHover()
            return
        }
        presentPencilHover(sample)
    }

    private func presentPencilHover(_ sample: PencilHoverSample) {
        let entering = hoverStream.latest == nil
        pencilIndicator.show(sample, erasing: pencilEraserMode)
        if let packet = hoverStream.offer(sample, erasing: pencilEraserMode, now: CACurrentMediaTime()) {
            sendPencilHover(packet)
        }
        if entering { updateCursor() }
        if hoverStream.pending == nil {
            stopHoverTick()
        } else if hoverTick == nil {
            let tick = CADisplayLink(target: self, selector: #selector(flushPencilHover))
            tick.preferredFrameRateRange = CAFrameRateRange(minimum: 30, maximum: 60, preferred: 60)
            hoverTick = tick
            tick.add(to: .main, forMode: .common)
        }
    }

    @objc private func flushPencilHover() {
        guard canHover, let hoverFrame, hoverFrame == hoverVideoFrame else {
            endPencilHover()
            return
        }
        guard let packet = hoverStream.flush(now: CACurrentMediaTime()) else {
            if hoverStream.pending == nil { stopHoverTick() }
            return
        }
        sendPencilHover(packet)
    }

    private func stopHoverTick() {
        hoverTick?.invalidate()
        hoverTick = nil
    }

    private func sendPencilHover(_ packet: PencilHoverStream.Packet) {
        bridge.pen(phase: 0, packet.position.x, packet.position.y, pressure: 0,
                   tiltX: packet.tiltX, tiltY: packet.tiltY, flags: packet.erasing ? 2 : 0)
    }

    private func endPencilHover() {
        stopHoverTick()
        guard hoverStream.latest != nil else { return }
        hoverStream.reset()
        pencilIndicator.hide()
        updateCursor()
    }

    private func penPressure(_ t: UITouch) -> CGFloat {
        t.maximumPossibleForce > 0 ? t.force / t.maximumPossibleForce : 0.5
    }

    private func penTilt(_ t: UITouch) -> (x: Int, y: Int) {
        PencilTilt.tiltDegrees(altitudeAngle: t.altitudeAngle, azimuthUnitVector: t.azimuthUnitVector(in: self))
    }

    private func penBegan(_ t: UITouch) {
        guard penTouch == nil, let n = toStream(t.location(in: self)) else { return }
        trackpad.flushPendingTap()
        // The pen owns the screen, as on Android: a finger gesture in progress ends (buttons
        // come up) and fingers are ignored until the pen lifts.
        if route != .none { cancelGesture() }
        penTouch = t
        lastPenNorm = n
        // Windows consumes the eraser flag on the whole contact, from down through up.
        pencilStrokeFlags = pencilEraserMode ? 2 : 0
        let tilt = penTilt(t)
        bridge.pen(phase: 1, n.x, n.y, pressure: penPressure(t), tiltX: tilt.x, tiltY: tilt.y, flags: pencilStrokeFlags)
    }

    private func penMoved(_ t: UITouch) {
        guard let n = toStream(t.location(in: self)) else { return }
        lastPenNorm = n
        let tilt = penTilt(t)
        bridge.pen(phase: 2, n.x, n.y, pressure: penPressure(t), tiltX: tilt.x, tiltY: tilt.y, flags: pencilStrokeFlags)
    }

    private func penEnded(_ t: UITouch, cancelled: Bool) {
        finishPenStroke(at: toStream(t.location(in: self)) ?? lastPenNorm, tilt: penTilt(t), cancelled: cancelled)
    }

    /// Phase 3 lifts the pen. Phase 4 cancels the contact (the system took the touch, the
    /// picture changed), so Windows Ink drops the stroke instead of committing it.
    private func finishPenStroke(at n: CGPoint, tilt: (x: Int, y: Int), cancelled: Bool) {
        guard penTouch != nil else { return }
        bridge.pen(phase: cancelled ? 4 : 3, n.x, n.y, pressure: 0, tiltX: tilt.x, tiltY: tilt.y, flags: pencilStrokeFlags)
        penTouch = nil
    }

    // MARK: - iPad trackpad / mouse (absolute pointer, real buttons, wheel)

    private func isPointerTouch(_ t: UITouch) -> Bool {
        t === pointerTouch || extraPointerTouches.contains(where: { $0 === t })
    }

    /// UIKit buttons to host buttons: primary = left (0), secondary = right (1), the third
    /// button = middle (2), the fourth and fifth = X1 / X2 (3, 4: back and forward).
    private static func hostButtons(_ mask: UIEvent.ButtonMask) -> Set<Int> {
        var buttons = Set<Int>()
        for n in 1...5 where mask.contains(.button(n)) {
            buttons.insert(n - 1)
        }
        return buttons
    }

    /// Presses and releases host buttons so that exactly `target` is held.
    private func setPointerButtons(_ target: Set<Int>) {
        for b in pointerButtons.subtracting(target).sorted() {
            bridge.mouseButton(b, down: false)
        }
        for b in target.subtracting(pointerButtons).sorted() {
            bridge.mouseButton(b, down: true)
        }
        pointerButtons = target
    }

    private func pointerAt(_ p: CGPoint) {
        pointerPos = p
        guard let n = toStream(p) else { return }
        cursorNorm = n
        mouseMoveThrottled(n)
        updateCursor()
        updatePointerEdgePan()
    }

    private func pointerBegan(_ t: UITouch, event: UIEvent?) {
        let buttons = Self.hostButtons(event?.buttonMask ?? [])
        guard pointerTouch == nil else {
            // A second button while one is held can arrive as a touch of its own.
            extraPointerTouches.append(t)
            if !buttons.isEmpty { setPointerButtons(pointerButtons.union(buttons)) }
            return
        }
        trackpad.flushPendingTap()
        pointerTouch = t
        let p = t.location(in: self)
        pointerPos = p
        if let n = toStream(p) {
            cursorNorm = n
            bridge.mouseMove(n.x, n.y)
            lastMouseSentMs = Self.nowMs()
            if touchMode == .direct { lastTapNorm = n }
        }
        // A click that reports no button is a left click.
        setPointerButtons(buttons.isEmpty ? [0] : buttons)
        updateCursor()
    }

    private func pointerMoved(_ t: UITouch, event: UIEvent?) {
        pointerAt(t.location(in: self))
        // A button pressed or let go during the press. An empty mask while a touch is still
        // down carries no information.
        let buttons = Self.hostButtons(event?.buttonMask ?? [])
        if !buttons.isEmpty && buttons != pointerButtons { setPointerButtons(buttons) }
    }

    private func pointerLifted(_ t: UITouch, event: UIEvent?) {
        if let i = extraPointerTouches.firstIndex(where: { $0 === t }) {
            extraPointerTouches.remove(at: i)
        } else if t === pointerTouch && !extraPointerTouches.isEmpty {
            // Another button is still down: its touch carries on as the pointer.
            pointerTouch = extraPointerTouches.removeFirst()
        } else {
            pointerEnded()
            return
        }
        let buttons = Self.hostButtons(event?.buttonMask ?? [])
        if !buttons.isEmpty && buttons != pointerButtons { setPointerButtons(buttons) }
    }

    private func pointerEnded() {
        mouseMoveThrottled(cursorNorm, force: true)
        setPointerButtons([])
        pointerTouch = nil
        extraPointerTouches.removeAll()
        releaseModifiersHandler()
        if hasTypingOverlay { relayout() } else { updateCursor() }
    }

    /// Lets go of every iPad pointer button (the app leaves, the picture changes).
    private func releasePointer() {
        setPointerButtons([])
        pointerTouch = nil
        pointerHovering = false
        extraPointerTouches.removeAll()
        stopPointerEdgeTimer()
        updateCursor()
    }

    /// While zoomed in, the iPad pointer at an edge slides the picture, so the whole desktop
    /// stays in reach (in trackpad mode fingers get the same from autoPanForCursor).
    private func updatePointerEdgePan() {
        let m = autoPanMargin
        let nearEdge = pointerPos.x < m || pointerPos.y < m ||
            pointerPos.x > container.width - m || pointerPos.y > container.height - m
        if zoom > 1.02 && nearEdge {
            if pointerEdgeTimer == nil {
                pointerEdgeTimer = Timer.scheduledTimer(
                    timeInterval: 0.016, target: self, selector: #selector(pointerEdgeTick), userInfo: nil, repeats: true
                )
            }
        } else {
            stopPointerEdgeTimer()
        }
    }

    private func stopPointerEdgeTimer() {
        pointerEdgeTimer?.invalidate()
        pointerEdgeTimer = nil
    }

    @objc private func pointerEdgeTick() {
        guard canSendInput, edgeAutoPan(pointerPos, margin: autoPanMargin) else {
            stopPointerEdgeTimer()
            return
        }
        // The pointer stays put on this screen while the desktop slides under it.
        guard let n = toStream(pointerPos) else { return }
        cursorNorm = n
        mouseMoveThrottled(n)
        updateCursor()
    }

    @objc private func onHover(_ g: UIHoverGestureRecognizer) {
        switch g.state {
        case .began, .changed:
            guard canSendInput else { return }
            endPencilHover()
            pointerHovering = true
            onScreenInteraction()
            pointerAt(g.location(in: self))
        default:
            // The pointer left the screen view (onto a control, or away).
            pointerHovering = false
            stopPointerEdgeTimer()
            updateCursor()
        }
    }

    @objc private func onScroll(_ g: UIPanGestureRecognizer) {
        guard canSendInput else { return }
        switch g.state {
        case .began:
            stopScrollMomentum()
            onScreenInteraction()
            trackpad.flushPendingTap()
            if pendingWin != nil { pendingWinUsed = true }
            scrollRemainder = .zero
            // A trackpad or mouse wheel scrolls the pane under the pointer, so the host cursor
            // goes there first (the on-screen wheel uses the last tap: prepareWheel).
            pointerPos = g.location(in: self)
            if let n = toStream(pointerPos) {
                cursorNorm = n
                bridge.mouseMove(n.x, n.y)
                lastMouseSentMs = Self.nowMs()
                updateCursor()
            }
        case .changed:
            onScreenInteraction()
            let t = g.translation(in: self)
            g.setTranslation(.zero, in: self)
            // About 40 points of two-finger travel per wheel notch (120).
            scrollRemainder.x += t.x * 3
            scrollRemainder.y += t.y * 3
            let vy = Int(scrollRemainder.y)
            if vy != 0 {
                bridge.wheel(vy, horizontal: false)
                scrollRemainder.y -= CGFloat(vy)
            }
            let vx = Int(scrollRemainder.x)
            if vx != 0 {
                bridge.wheel(-vx, horizontal: true)
                scrollRemainder.x -= CGFloat(vx)
            }
        default:
            break
        }
    }

    // MARK: - Hardware keyboard

    override var canBecomeFirstResponder: Bool { true }

    // Three fingers toggle the key bar; they are not UIKit's undo / copy / paste gestures.
    override var editingInteractionConfiguration: UIEditingInteractionConfiguration { .none }

    /// Ctrl, Shift, Alt, Win on either side.
    private static let modifierScans: Set<Int> = [0x1D, 0xE01D, 0x2A, 0x36, 0x38, 0xE038, 0xE05B, 0xE05C]
    /// Left and right Win (Cmd on an iPad keyboard).
    private static let winScans: Set<Int> = [0xE05B, 0xE05C]
    /// Caps Lock, Num Lock and Scroll Lock toggle on every key down, so they never repeat.
    private static let toggleScans: Set<Int> = [0x3A, 0x45, 0x46]
    /// A held key repeats after 500 ms, then every 33 ms: Windows does not auto-repeat
    /// injected keys (Android forwards the system's repeated key downs instead).
    private static let keyRepeatDelay: TimeInterval = 0.5
    private static let keyRepeatInterval: TimeInterval = 0.033

    private static func scan(_ p: UIPress) -> Int {
        guard let k = p.key else { return 0 }
        return Scan.forHIDUsage(k.keyCode.rawValue)
    }

    /// A Mac host gets ⌘ as Ctrl and ⌃ as Win, so each arrives on the Mac as itself.
    private func remoteScan(_ p: UIPress) -> Int {
        let s = Self.scan(p)
        return model?.hostMac == true ? MacKeys.hardwareScan(s) : s
    }

    /// Windows hosts only: a lone Cmd is the Start menu (see `pendingWin`).
    private var holdsBackWin: Bool { model?.hostMac != true }

    override func didMoveToWindow() {
        super.didMoveToWindow()
        if window != nil {
            if isActive && model?.layer == .fullscreen {
                video.claimHost(self)
                DispatchQueue.main.async { [weak self] in
                    guard let self, self.window != nil, self.isActive, self.model?.layer == .fullscreen else { return }
                    _ = self.becomeFirstResponder()
                }
            }
            setNeedsLayout()
        } else {
            cancelInput()
            pendingTapTimer?.invalidate()
            pendingTapTimer = nil
        }
    }

    override func resignFirstResponder() -> Bool {
        let resigned = super.resignFirstResponder()
        // The draft field (or anything else) takes the keyboard: nothing stays held down.
        if resigned { releaseHardwareKeys() }
        return resigned
    }

    override func pressesBegan(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        guard canSendInput else {
            super.pressesBegan(presses, with: event)
            return
        }
        var unhandled = Set<UIPress>()
        var scans: [Int] = []
        for press in presses {
            let scan = remoteScan(press)
            if scan == 0 {
                unhandled.insert(press)
            } else {
                scans.append(scan)
            }
        }
        if !scans.isEmpty {
            // Stop any coasting scroll before a modifier (like Ctrl) goes down, and let any
            // trackpad tap held back for a double tap reach the computer first.
            stopScrollMomentum()
            trackpad.flushPendingTap()
            // UIKit delivers an unordered set. Arm Cmd before processing other modifiers,
            // then send ordinary keys so a same-batch Cmd+E becomes Win down followed by E.
            for scan in scans where Self.winScans.contains(scan) { hardwareKeyDown(scan) }
            for scan in scans where Self.modifierScans.contains(scan) && !Self.winScans.contains(scan) {
                hardwareKeyDown(scan)
            }
            for scan in scans where !Self.modifierScans.contains(scan) { hardwareKeyDown(scan) }
        }
        if !unhandled.isEmpty { super.pressesBegan(unhandled, with: event) }
    }

    override func pressesEnded(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        keysUp(presses, event: event, cancelled: false)
    }

    override func pressesCancelled(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        keysUp(presses, event: event, cancelled: true)
    }

    private func keysUp(_ presses: Set<UIPress>, event: UIPressesEvent?, cancelled: Bool) {
        guard canSendInput else {
            releaseHardwareKeys()
            if cancelled { super.pressesCancelled(presses, with: event) } else { super.pressesEnded(presses, with: event) }
            return
        }
        var unhandled = Set<UIPress>()
        var scans: [Int] = []
        for press in presses {
            let scan = remoteScan(press)
            if scan == 0 {
                unhandled.insert(press)
            } else {
                scans.append(scan)
            }
        }
        var keyUp = false
        if !scans.isEmpty {
            trackpad.flushPendingTap()
            // End the ordinary keys before releasing any of their hardware modifiers.
            for scan in scans where !Self.modifierScans.contains(scan) {
                if hardwareKeyUp(scan, cancelled: cancelled) { keyUp = true }
            }
            for scan in scans where Self.modifierScans.contains(scan) { _ = hardwareKeyUp(scan, cancelled: cancelled) }
        }
        // A hardware key is "the next key" for armed key bar modifiers too.
        if keyUp && !cancelled { releaseModifiersHandler() }
        if unhandled.isEmpty { return }
        if cancelled { super.pressesCancelled(unhandled, with: event) } else { super.pressesEnded(unhandled, with: event) }
    }

    private func hardwareKeyDown(_ s: Int) {
        // The key bar already holds this modifier down on the computer.
        if holdsBackWin && Self.winScans.contains(s) {
            if pendingWin == nil && !heldKeys.contains(s) {
                pendingWin = s
                pendingWinUsed = false
            }
            return
        }
        if Self.modifierScans.contains(s) {
            if pendingWin != nil { pendingWinUsed = true }
        } else {
            // Cmd + key arrives as Win + key.
            sendPendingWin()
        }
        if Self.modifierScans.contains(s) { modifiers?.setHardwareModifier(s, down: true) } else { bridge.key(s, down: true) }
        heldKeys.insert(s)
        if !Self.modifierScans.contains(s) && !Self.toggleScans.contains(s) {
            startKeyRepeat(s)
        }
    }

    /// True when a non-modifier key came up.
    private func hardwareKeyUp(_ s: Int, cancelled: Bool) -> Bool {
        if s == repeatingScan { stopKeyRepeat() }
        if s == pendingWin {
            pendingWin = nil
            // Cmd pressed and let go on its own is a Win tap (the Start menu). A cancelled
            // press, or one used with another modifier, a click or a scroll, is dropped.
            if !cancelled && !pendingWinUsed && !latchedModifier(s) {
                bridge.key(s, down: true)
                bridge.key(s, down: false)
            }
            return false
        }
        guard heldKeys.remove(s) != nil else { return false }
        if Self.modifierScans.contains(s) { modifiers?.setHardwareModifier(s, down: false) } else { bridge.key(s, down: false) }
        return !Self.modifierScans.contains(s)
    }

    private func sendPendingWin() {
        guard let w = pendingWin else { return }
        pendingWin = nil
        modifiers?.setHardwareModifier(w, down: true)
        heldKeys.insert(w)
    }

    /// Lifts every hardware key the computer still holds and drops a held-back Cmd: UIKit may
    /// never end the presses that were down when the app or the screen lost the keyboard.
    private func releaseHardwareKeys() {
        stopKeyRepeat()
        pendingWin = nil
        pendingWinUsed = false
        guard !heldKeys.isEmpty else { return }
        let held = heldKeys
        heldKeys.removeAll()
        // Ordinary keys first, then the modifiers, as fingers would let go.
        let keys = held.filter { !Self.modifierScans.contains($0) }.sorted()
        let mods = held.filter { Self.modifierScans.contains($0) }.sorted()
        for s in keys {
            bridge.key(s, down: false)
        }
        modifiers?.releaseHardwareModifiers(Set(mods))
    }

    private func startKeyRepeat(_ s: Int) {
        stopKeyRepeat()
        repeatingScan = s
        keyRepeatTimer = Timer.scheduledTimer(
            timeInterval: Self.keyRepeatDelay, target: self, selector: #selector(keyRepeatBegin), userInfo: nil, repeats: false
        )
    }

    private func stopKeyRepeat() {
        keyRepeatTimer?.invalidate()
        keyRepeatTimer = nil
        repeatingScan = 0
    }

    @objc private func keyRepeatBegin() {
        keyRepeatTimer = Timer.scheduledTimer(
            timeInterval: Self.keyRepeatInterval, target: self, selector: #selector(keyRepeatTick), userInfo: nil, repeats: true
        )
        keyRepeatTick()
    }

    /// Another key down without an up: Windows treats it as the key's auto-repeat.
    @objc private func keyRepeatTick() {
        guard canSendInput, repeatingScan != 0, heldKeys.contains(repeatingScan) else {
            stopKeyRepeat()
            return
        }
        bridge.key(repeatingScan, down: true)
    }
}

// MARK: - Gesture callbacks

extension RemoteScreenView: TrackpadCallbacks {
    func currentCursor() -> CGPoint { cursorNorm }

    func syncCursorForGestureStart() {
        guard let hostCursorPosition else { return }
        cursorNorm = hostCursorPosition
        updateCursor()
    }

    func sendMouseMove(nx: CGFloat, ny: CGFloat) {
        bridge.mouseMove(nx, ny)
        lastMouseSentMs = Self.nowMs()
    }

    func sendMouseButton(button: Int, down: Bool) {
        if route == .direct {
            mouseMoveThrottled(cursorNorm, force: true)
        }
        bridge.mouseButton(button, down: down)
        if down && route != .none { pressedInGesture = true }
    }

    func applyTrackpadDelta(dx: CGFloat, dy: CGFloat, dtMs: CGFloat, forceSend: Bool) {
        moveCursorBy(dx, dy, dtMs: dtMs, force: forceSend)
    }

    func sendWheel(delta: Int, horizontal: Bool) {
        bridge.wheel(delta, horizontal: horizontal)
    }

    func onTapDragArmedHaptic() {
        playFeedbackHaptic(level: feedbackPrefs.trackpadHaptic, style: .selection)
    }

    func onTapHaptic() {
        playFeedbackHaptic(level: activeGestureHapticLevel, style: .light)
    }

    func onLongPressRightBuzz() {
        playFeedbackHaptic(level: feedbackPrefs.trackpadHaptic, style: .medium)
    }

    func onRightClickHaptic() {
        playFeedbackHaptic(level: activeGestureHapticLevel, style: .medium)
    }

    func onThreeFingerHaptic() {
        playFeedbackHaptic(level: activeGestureHapticLevel, style: .light)
    }

    func onRippleAtCursor(isRight: Bool) {
        guard feedbackPrefs.trackpadRipple else { return }
        if let p = toScreen(cursorNorm) { ripple(at: p, right: isRight) }
    }

    func schedulePendingTapFlush(token: Int64, delayMs: Int64) {
        pendingTapTimer?.invalidate()
        pendingTapTimer = Timer.scheduledTimer(
            timeInterval: Double(delayMs) / 1000,
            target: self,
            selector: #selector(pendingTapFired(_:)),
            userInfo: token,
            repeats: false
        )
    }

    func cancelPendingTapFlush() {
        pendingTapTimer?.invalidate()
        pendingTapTimer = nil
    }

    // Shared by both protocols.

    func onLocalPinchPan(centroid: CGPoint, prevCentroid: CGPoint?, span: CGFloat, prevSpan: CGFloat) {
        applyPinchPan(centroid: centroid, prev: prevCentroid, span: span, prevSpan: prevSpan, recenterCursor: route == .trackpad)
    }

    func onReleaseModifiers() { releaseModifiersHandler() }

    func onToggleKeyboard() { toggleKeyboardHandler() }

    func onScrollFling(vx: CGFloat, vy: CGFloat) {
        startScrollMomentum(vx: vx, vy: vy)
    }
}

extension RemoteScreenView: DirectCallbacks {
    func onMouseTo(pos: CGPoint) {
        // Intermediate drag moves are throttled; down/up/click and initial drag step are forced.
        let isIntermediateDrag = route == .direct && isDirectDragStreaming && direct.leftButtonDown
        mouseTo(pos, force: !isIntermediateDrag)
    }

    func onDragStarted(pos: CGPoint) {
        isDirectDragStreaming = true
        dragPos = pos
        syncEdgeTimer()
        updateCursor()
    }

    func onDragMoved(pos: CGPoint) {
        dragPos = pos
        syncEdgeTimer()
        updateCursor()
    }

    func onDragEnded() {
        isDirectDragStreaming = false
        stopEdgeTimer()
        updateCursor()
        // A drag interrupted by a second finger ends without the usual release.
        releaseModifiersHandler()
    }

    func onHoldBuzz() {
        playFeedbackHaptic(level: feedbackPrefs.directHaptic, style: .medium)
        updateCursor()
    }

    func onRipple(pos: CGPoint, isRight: Bool) {
        guard feedbackPrefs.directRipple else { return }
        ripple(at: pos, right: isRight)
    }
}

extension RemoteScreenView: UIPencilInteractionDelegate {
    func pencilInteractionDidTap(_ interaction: UIPencilInteraction) {
        let action = UIPencilInteraction.preferredTapAction
        guard action == .switchEraser || action == .switchPrevious else { return }
        togglePencilEraser()
    }

    @available(iOS 17.5, *)
    func pencilInteraction(_ interaction: UIPencilInteraction, didReceiveTap tap: UIPencilInteraction.Tap) {
        let action = UIPencilInteraction.preferredTapAction
        guard action == .switchEraser || action == .switchPrevious else { return }
        togglePencilEraser()
    }

    @available(iOS 17.5, *)
    func pencilInteraction(_ interaction: UIPencilInteraction, didReceiveSqueeze squeeze: UIPencilInteraction.Squeeze) {
        let action = UIPencilInteraction.preferredSqueezeAction
        guard squeeze.phase == .ended, action == .switchEraser || action == .switchPrevious else { return }
        togglePencilEraser()
    }

    private func togglePencilEraser() {
        guard isActive, canSendInput else { return }
        pencilEraserMode.toggle()
        if let sample = hoverStream.latest {
            if canHover, sample.frame == hoverVideoFrame { presentPencilHover(sample) } else { endPencilHover() }
        }
        playFeedbackHaptic(level: feedbackPrefs.uiHaptic, style: .selection)
        onScreenInteraction()
        onToast(pencilEraserMode ? "Apple Pencil：橡皮擦" : "Apple Pencil：画笔")
    }
}

extension RemoteScreenView: UIPointerInteractionDelegate {
    /// In trackpad mode the host cursor is drawn on the picture: the iPad's own pointer hides,
    /// so there is one cursor, not two. Direct mode keeps the system pointer.
    func pointerInteraction(_ interaction: UIPointerInteraction, styleFor region: UIPointerRegion) -> UIPointerStyle? {
        systemPointerHidden ? UIPointerStyle.hidden() : nil
    }
}

/// SwiftUI host for [RemoteScreenView].
struct RemoteScreen: UIViewRepresentable {
    @ObservedObject var model: AppModel
    let controller: ScreenController
    let modifiers: KeyModifiers
    let active: Bool
    let topCoveredInset: CGFloat
    let keyboardFrame: CGRect?
    let onToggleKeyboard: () -> Void
    let onReleaseModifiers: () -> Void
    let onScreenInteraction: () -> Void
    let latchedModifier: (Int) -> Bool

    func makeUIView(context: Context) -> RemoteScreenView {
        let v = RemoteScreenView(video: RcBridge.shared.video, model: model)
        v.modifiers = modifiers
        v.controller = controller
        v.isActive = active
        controller.view = v
        if active && model.layer == .fullscreen {
            RcBridge.shared.video.claimHost(v)
        }
        return v
    }

    func updateUIView(_ v: RemoteScreenView, context: Context) {
        v.isActive = active
        v.inputEnabled = active && model.canSendSessionInput
        if active && model.layer == .fullscreen {
            RcBridge.shared.video.claimHost(v)
        }
        v.toggleKeyboardHandler = onToggleKeyboard
        v.releaseModifiersHandler = onReleaseModifiers
        v.onScreenInteraction = onScreenInteraction
        v.onToast = { [weak model] msg in model?.showToast(msg) }
        v.latchedModifier = latchedModifier
        v.topCoveredInset = topCoveredInset
        v.keyboardFrame = keyboardFrame
        v.streamSize = model.streamSize
        if let m = model.monitors.first(where: { $0.index == model.currentMonitor }) {
            v.monitorSize = CGSize(width: m.width, height: m.height)
        } else {
            v.monitorSize = nil
        }
        v.cursorMetaKind = model.cursorMetaKind
        v.cursorVisible = model.cursorVisible
        v.touchMode = model.touchMode
        if v.cursorGlyph?.image !== model.cursor?.image {
            v.cursorGlyph = model.cursor
        }
        // Last, so the sizes above are current when the window is framed.
        v.setWindowFocus(Self.windowFocusTarget(model), currentMonitor: model.currentMonitor)
    }

    /// The active window (fullscreen opened from a window card) with its monitor's size.
    private static func windowFocusTarget(_ model: AppModel) -> RemoteScreenView.WindowFocusTarget? {
        guard let w = model.activeWindow else { return nil }
        var size: CGSize?
        if let m = model.monitors.first(where: { $0.index == w.monitor }), m.width > 0, m.height > 0 {
            size = CGSize(width: m.width, height: m.height)
        }
        return RemoteScreenView.WindowFocusTarget(
            hwnd: w.hwnd,
            bounds: CGRect(x: w.rx, y: w.ry, width: w.rw, height: w.rh),
            monitor: w.monitor,
            monitorSize: size
        )
    }

    static func dismantleUIView(_ v: RemoteScreenView, coordinator: ()) {
        v.isActive = false
        v.cancelInput()
        RcBridge.shared.video.releaseHost(v)
    }
}
