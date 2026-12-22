import SwiftUI
import UIKit

/// Preference key reporting the bottom edge of the open key bar in global coordinates.
private struct TopControlsBottomKey: PreferenceKey {
    static let defaultValue: CGFloat = 0
    static func reduce(value: inout CGFloat, nextValue: () -> CGFloat) {
        value = max(value, nextValue())
    }
}

/// Full-screen remote desktop with the floating toolbar, key bar and the two wheels.
struct SessionView: View {
    @ObservedObject var model: AppModel
    @StateObject private var screen = ScreenController()
    @StateObject private var modifiers = KeyModifiers()
    @State private var keyBarOpen = false
    @State private var toolbarDimmed = false
    @State private var dimWork: DispatchWorkItem?
    @State private var lastToolbarWake: TimeInterval = 0
    @State private var keyboardFrame: CGRect?
    @State private var topControlsBottom: CGFloat = 0
    @State private var hooksOwner = UUID()
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        ZStack {
            Color.black.ignoresSafeArea()

            GeometryReader { geo in
                RemoteScreen(
                    model: model,
                    controller: screen,
                    modifiers: modifiers,
                    active: model.layer == .fullscreen,
                    topCoveredInset: keyBarOpen && isStreaming ? max(0, topControlsBottom - geo.frame(in: .global).minY) : 0,
                    keyboardFrame: keyBarOpen && isStreaming ? keyboardFrame : nil,
                    onToggleKeyboard: { toggleKeyBar() },
                    onReleaseModifiers: { modifiers.releaseArmed() },
                    onScreenInteraction: { dimToolbar() },
                    latchedModifier: { scan in modifiers.state(scan) != .off }
                )
            }
            .ignoresSafeArea()

            // The animation is scoped to the overlay, so the wheels and toolbar are not faded.
            ZStack {
                if model.hasNoDisplay {
                    Rectangle().fill(.black.opacity(0.8)).ignoresSafeArea()
                    NoDisplayHintContent(model: model)
                        .padding(.horizontal, Theme.Spacing.xl)
                } else if !isStreaming {
                    ConnectingOverlay(model: model)
                }
            }
            .animation(Theme.Motion.fade, value: isStreaming)

            VStack(alignment: .leading, spacing: Theme.Spacing.s) {
                // Toolbar and key bar share one glass container so they sample the same region;
                // the container spacing is below the stack spacing, so they stay separate at rest.
                GlassGroup(spacing: Theme.Spacing.s) {
                    VStack(spacing: Theme.Spacing.m) {
                        SessionToolbar(
                            model: model,
                            screen: screen,
                            keyBarOpen: keyBarOpen && isStreaming,
                            dimmed: toolbarDimmed && isStreaming,
                            isStreaming: isStreaming,
                            onTouch: { wakeToolbar() },
                            onKeyboard: { toggleKeyBar() }
                        )
                        if keyBarOpen && isStreaming {
                            KeyBar(model: model, modifiers: modifiers, draft: model.draftBinding(for: model.activeDevice?.id ?? ""), onClose: { closeKeyBar() }, onReleaseFocus: { screen.focusScreen() }, beforeRemoteInput: { screen.flushPendingTap() })
                                .glassMaterializeTransition(fallback: keyBarFallbackTransition)
                        }
                    }
                }
                .background {
                    GeometryReader { proxy in
                        Color.clear.preference(key: TopControlsBottomKey.self, value: proxy.frame(in: .global).maxY)
                    }
                }
                .frame(maxWidth: .infinity)

                // Stats chip stacks under whatever is open, so it never covers the key bar.
                if model.showStatsHud && model.phase == .connected {
                    StatsHud(telemetry: model.telemetry)
                        .allowsHitTesting(false)
                }

                if !screen.capturingMouse {
                    elevatedHintPill
                }

                if let req = model.incomingRememberRequest {
                    RememberRequestBanner(
                        device: req,
                        onAgree: { model.agreeRemember(req) },
                        onRefuse: { model.refuseRemember(req) }
                    )
                    .frame(maxWidth: .infinity)
                    .transition(reduceMotion ? .opacity : .move(edge: .top).combined(with: .opacity))
                }
            }
            .opacity(screen.capturingMouse ? 0 : 1)
            .accessibilityHidden(screen.capturingMouse)
            .padding(.top, Theme.Spacing.s)
            .padding(.horizontal, Theme.Spacing.m)
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
            .animation(Theme.Motion.quick, value: model.incomingRememberRequest?.id)
            .animation(Theme.Motion.fade, value: model.hintCode == AppModel.elevatedHintCode)
            .onPreferenceChange(TopControlsBottomKey.self) { topControlsBottom = $0 }

            if screen.capturingMouse {
                elevatedHintPill
                    .padding(.top, 60)
                    .padding(.horizontal, Theme.Spacing.m)
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
                    .animation(Theme.Motion.fade, value: model.hintCode == AppModel.elevatedHintCode)
            }

            if isStreaming && !screen.capturingMouse {
                wheels
            }

            SessionToast(
                message: model.toast,
                clearsWheel: isStreaming && (model.feedbackPrefs.showScrollWheel || (screen.zoomed && model.feedbackPrefs.showPanWheel)),
                bottomObstruction: keyboardObstruction
            )
        }
        .ignoresSafeArea(.keyboard)
        .statusBarHidden(true)
        .persistentSystemOverlays(.hidden)
        .defersSystemGestures(on: .all)
        .onAppear {
            modifiers.model = model
            model.installInputHooks(
                owner: hooksOwner,
                releasedAll: { [weak m = modifiers] in m?.forget() },
                pictureChange: { [weak s = screen] in s?.cancelInput() }
            )
            modifiers.beforeChange = { [weak s = screen] in s?.flushPendingTap() }
            wakeToolbar()
        }
        .onDisappear {
            dimWork?.cancel()
            dimWork = nil
            modifiers.releaseAll()
            model.removeInputHooks(owner: hooksOwner)
        }
        .onReceive(NotificationCenter.default.publisher(for: UIResponder.keyboardWillChangeFrameNotification)) { note in
            guard keyBarOpen, isKeyboardNotificationForScreen(note) else { return }
            keyboardFrame = note.userInfo?[UIResponder.keyboardFrameEndUserInfoKey] as? CGRect
        }
        .onReceive(NotificationCenter.default.publisher(for: UIResponder.keyboardWillHideNotification)) { note in
            if isKeyboardNotificationForScreen(note) { keyboardFrame = nil }
        }
        .onChange(of: keyBarOpen) { _ in wakeToolbar() }
        .onChange(of: isStreaming) { streaming in
            if !streaming && keyBarOpen { closeKeyBar(restoreFocus: false) }
        }
    }

    @ViewBuilder
    private var elevatedHintPill: some View {
        if model.hintCode == AppModel.elevatedHintCode && !model.hintMessage.isEmpty && isStreaming {
            Text(model.hintMessage)
                .font(.caption.weight(.medium))
                .foregroundStyle(Color(red: 1.0, green: 0.83, blue: 0.50))
                .multilineTextAlignment(.center)
                .padding(.horizontal, 14)
                .padding(.vertical, 7)
                .background(
                    Capsule()
                        .fill(Color(red: 0.10, green: 0.09, blue: 0.06).opacity(0.85))
                        .overlay(
                            Capsule()
                                .strokeBorder(Color(red: 1.0, green: 0.78, blue: 0.40).opacity(0.5), lineWidth: 0.75)
                        )
                )
                .frame(maxWidth: .infinity)
                .allowsHitTesting(false)
                .transition(.opacity)
        }
    }

    /// Bottom left: pan wheel while zoomed. Bottom right: scroll wheel. Both stay up while typing.
    private var wheels: some View {
        HStack(alignment: .bottom) {
            if screen.zoomed && model.feedbackPrefs.showPanWheel {
                PanWheel(
                    hapticLevel: model.feedbackPrefs.keyboardWheelHaptic,
                    onPan: { nx, ny, dt in
                        guard isStreaming else { return }
                        dimToolbar()
                        screen.panStep(nx: nx, ny: ny, dt: dt)
                    },
                    onEnd: { screen.panEnded() }
                )
                .frame(width: Theme.Size.wheel, height: Theme.Size.wheel)
                .transition(reduceMotion ? .opacity : .scale(scale: 0.84).combined(with: .opacity))
            }
            Spacer(minLength: 0)
            if model.feedbackPrefs.showScrollWheel {
                ScrollWheel(
                    hapticLevel: model.feedbackPrefs.keyboardWheelHaptic,
                    onStart: {
                        guard isStreaming else { return }
                        dimToolbar()
                        screen.prepareWheel()
                    },
                    onStep: { delta, horizontal in
                        guard isStreaming else { return }
                        dimToolbar()
                        model.bridge.wheel(delta, horizontal: horizontal)
                    }
                )
                .frame(width: Theme.Size.wheel, height: Theme.Size.wheel)
            }
        }
        .padding(.horizontal, Theme.Spacing.xl)
        .padding(.bottom, Theme.Spacing.xl + keyboardObstruction)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottom)
        .animation(reduceMotion ? Theme.Motion.fade : Theme.Motion.quick, value: screen.zoomed)
        .animation(reduceMotion ? Theme.Motion.fade : Theme.Motion.quick, value: model.feedbackPrefs.showPanWheel)
        .animation(reduceMotion ? Theme.Motion.fade : Theme.Motion.quick, value: model.feedbackPrefs.showScrollWheel)
    }

    /// True once the session is connected and the first video frame has arrived.
    private var isStreaming: Bool {
        model.canSendSessionInput
    }

    /// Before iOS 26 the key bar slides down from the toolbar; under Reduce Motion it only fades.
    /// On iOS 26 the system materialize transition is used and adapts by itself.
    private var keyBarFallbackTransition: AnyTransition {
        reduceMotion ? AnyTransition.opacity : AnyTransition.move(edge: .top).combined(with: .opacity)
    }

    private var keyBarAnimation: Animation {
        reduceMotion ? Theme.Motion.fade : Theme.Motion.quick
    }

    private func toggleKeyBar() {
        guard isStreaming else { return }
        if keyBarOpen {
            closeKeyBar()
        } else {
            withAnimation(keyBarAnimation) {
                keyBarOpen = true
            }
        }
    }

    private func closeKeyBar(restoreFocus: Bool = true) {
        withAnimation(keyBarAnimation) {
            keyBarOpen = false
        }
        keyboardFrame = nil
        modifiers.releaseAll()
        if restoreFocus { screen.focusScreen() }
    }

    private func wakeToolbar() {
        if toolbarDimmed { toolbarDimmed = false }
        if keyBarOpen {
            dimWork?.cancel()
            dimWork = nil
            return
        }
        let now = ProcessInfo.processInfo.systemUptime
        // Pointer movement and wheel repeats can arrive every frame.
        if dimWork != nil && now - lastToolbarWake < 0.1 { return }
        lastToolbarWake = now
        dimWork?.cancel()
        let work = DispatchWorkItem {
            toolbarDimmed = true
            dimWork = nil
        }
        dimWork = work
        DispatchQueue.main.asyncAfter(deadline: .now() + 2.4, execute: work)
    }

    /// Working on the picture tucks the toolbar away at once, as on Android; only the toolbar
    /// itself, the key bar and the options wake it.
    private func dimToolbar() {
        guard !keyBarOpen else { return }
        dimWork?.cancel()
        dimWork = nil
        if !toolbarDimmed { toolbarDimmed = true }
    }

    /// Height of the software keyboard over the bottom of the screen (0 when floating or hidden).
    private var keyboardObstruction: CGFloat {
        guard let kb = keyboardFrame, let view = screen.view, let window = view.window else { return 0 }
        let frame = window.screen.coordinateSpace.convert(kb, to: view)
        return max(0, ImeLift.bottomOcclusion(keyboard: frame, bounds: view.bounds) - view.safeAreaInsets.bottom)
    }

    private func isKeyboardNotificationForScreen(_ note: Notification) -> Bool {
        // From iOS 16.1 onwards the notification object identifies the keyboard's screen.
        guard let kbScreen = note.object as? UIScreen else { return true }
        return kbScreen === screen.view?.window?.screen
    }
}
