import SwiftUI
import UIKit

/// After connecting: a live preview of the desktop plus the computer's running windows, as on
/// Android (HubScreen.kt). Tap the preview for the whole desktop; tap a window to bring it to
/// the front in the preview, tap it again to go fullscreen.
struct HubView: View {
    @ObservedObject var model: AppModel
    @State private var pinnedApp: String?
    @State private var showingMonitorManagement = false
    @State private var createDisplayAfterDismiss = false
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private static let padH: CGFloat = 14
    private static let tvRadius: CGFloat = 12
    private static let topBarHeight: CGFloat = 58

    var body: some View {
        GeometryReader { geo in
            let apps = DockApp.groups(model.hubWindows)
            let showDock = apps.count >= 2
            let dockRoom: CGFloat = showDock ? 80 : 0
            let ratio = mainRatio
            let side = HubLayout.compute(
                w: geo.size.width - Self.padH * 2,
                h: geo.size.height - Self.topBarHeight - dockRoom,
                pcRatio: ratio,
                dockRoom: 0
            ).sideBySide
            let compactBar = side && geo.size.height < 520
            VStack(spacing: 0) {
                HubTopBar(model: model, wide: side, compact: compactBar, onManageDisplays: showMonitorManagement)
                if !side && showMonitorControls {
                    MonitorPill(model: model, onManage: showMonitorManagement)
                        .disabled(model.phase != .connected)
                        .padding(.top, 2)
                        .padding(.bottom, 6)
                }
                GeometryReader { inner in
                    let layout = HubLayout.compute(
                        w: inner.size.width,
                        h: inner.size.height,
                        pcRatio: ratio,
                        dockRoom: 0,
                        forceSide: side
                    )
                    ZStack(alignment: .topLeading) {
                        windowList(layout: layout)
                            .frame(width: layout.list.width, height: layout.list.height)
                            .offset(x: layout.list.minX, y: layout.list.minY)
                        HubDesktopTile(model: model, radius: Self.tvRadius)
                            .frame(width: layout.tv.width, height: layout.tv.height)
                            .offset(x: layout.tv.minX, y: layout.tv.minY)
                    }
                }
                .padding(.horizontal, Self.padH)
                .padding(.top, 4)
                .overlay(alignment: .top) {
                    if let req = model.incomingRememberRequest {
                        RememberRequestBanner(
                            device: req,
                            onAgree: { model.agreeRemember(req) },
                            onRefuse: { model.refuseRemember(req) }
                        )
                        .padding(.horizontal, Self.padH)
                        .padding(.top, 10)
                        .transition(reduceMotion ? .opacity : .move(edge: .top).combined(with: .opacity))
                    }
                }
                if showDock {
                    HubDock(
                        apps: apps,
                        icons: model.dockIcons,
                        pinned: pinnedApp,
                        compact: compactBar || !side,
                        onSelectAll: { pinnedApp = nil },
                        onTap: { key in pinnedApp = pinnedApp == key ? nil : key }
                    )
                    .padding(.horizontal, 12)
                    .padding(.bottom, compactBar ? 8 : 10)
                    .transition(reduceMotion ? .opacity : .move(edge: .bottom).combined(with: .opacity))
                }
            }
            .frame(width: geo.size.width, height: geo.size.height)
            .overlay {
                SessionToast(message: model.toast, clearsWheel: showDock)
            }
            .animation(reduceMotion ? nil : Theme.Motion.gentle, value: showDock)
            .animation(Theme.Motion.quick, value: model.incomingRememberRequest?.id)
        }
        .background(Theme.Colors.canvas.ignoresSafeArea())
        .sheet(isPresented: $showingMonitorManagement, onDismiss: managementDismissed) {
            NavigationStack {
                Form {
                    SessionMonitorSection(model: model, onSelect: hideManagement, onCreate: createDisplay)
                        .disabled(model.phase != .connected)
                }
                .navigationTitle("管理显示器")
                .navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    ToolbarItem(placement: .confirmationAction) {
                        Button("完成", action: hideManagement)
                    }
                }
            }
            .modifier(AppAppearanceModifier())
        }
        .onChange(of: model.phase) { phase in
            if phase != .connected && !model.hasNoDisplay { hideManagement() }
        }
        .onChange(of: model.hubWindows) { list in
            if let p = pinnedApp, !list.contains(where: { $0.appKey == p }) { pinnedApp = nil }
        }
    }

    private var showMonitorControls: Bool {
        model.phase == .connected || (model.phase == .paused && !model.monitors.isEmpty)
    }

    private func showMonitorManagement() {
        model.setSessionSheetPresented(true)
        showingMonitorManagement = true
    }

    private func hideManagement() { showingMonitorManagement = false }

    private func createDisplay() {
        createDisplayAfterDismiss = true
        hideManagement()
    }

    private func managementDismissed() {
        model.setSessionSheetPresented(false)
        let create = createDisplayAfterDismiss
        createDisplayAfterDismiss = false
        if create && !model.createVirtualDisplayOpen { model.openCreateVirtualDisplay() }
    }

    /// Layout follows the PC's main monitor only, so switching monitors never moves anything.
    private var mainRatio: CGFloat {
        if let m = model.monitors.first(where: { $0.primary }) ?? model.monitors.first, m.width > 0, m.height > 0 {
            return CGFloat(m.width) / CGFloat(m.height)
        }
        let s = model.streamSize
        return s.width > 0 && s.height > 0 ? s.width / s.height : 16.0 / 9.0
    }

    private var orderedWindows: [RunningWindowItem] {
        guard let p = pinnedApp else { return model.hubWindows }
        let top = model.hubWindows.filter { $0.appKey == p }
        if top.isEmpty { return model.hubWindows }
        return top + model.hubWindows.filter { $0.appKey != p }
    }

    @ViewBuilder
    private func windowList(layout: HubLayoutResult) -> some View {
        if model.hubWindows.isEmpty {
            Text(emptyWindowsText(sideBySide: layout.sideBySide))
                .font(.footnote)
                .foregroundStyle(.secondary)
                .multilineTextAlignment(.center)
                .frame(maxWidth: .infinity)
                .padding(.horizontal, 16)
                .padding(.vertical, 22)
                .background(Theme.Colors.surface, in: RoundedRectangle(cornerRadius: 15, style: .continuous))
                .frame(maxHeight: .infinity, alignment: .top)
                .padding(.top, 4)
        } else {
            ScrollViewReader { proxy in
                ScrollView {
                    LazyVGrid(columns: gridColumns(layout.columns), spacing: HubLayout.cardGap) {
                        ForEach(orderedWindows) { w in
                            WindowCard(
                                window: w,
                                icon: model.appIcons[w.appKey],
                                thumb: model.windowThumbs[w.hwnd],
                                selected: model.activeWindow?.hwnd == w.hwnd,
                                action: { model.focusWindow(w) }
                            )
                            .disabled(model.phase != .connected)
                            .id(w.hwnd)
                        }
                    }
                    .padding(.top, 4)
                    .padding(.bottom, 4)
                    .animation(reduceMotion ? nil : Theme.Motion.gentle, value: pinnedApp)
                }
                .scrollIndicators(.hidden)
                .onChange(of: pinnedApp) { _ in
                    if let first = orderedWindows.first {
                        withAnimation(reduceMotion ? nil : Theme.Motion.gentle) { proxy.scrollTo(first.hwnd, anchor: .top) }
                    }
                }
            }
        }
    }

    /// Only a live session can open the desktop by tapping the picture.
    private func emptyWindowsText(sideBySide: Bool) -> String {
        guard model.phase == .connected else { return "连接后显示电脑上运行的窗口" }
        return sideBySide ? "等待同步运行中的窗口（点左侧画面直接进入桌面）" : "等待同步运行中的窗口（点上方画面直接进入桌面）"
    }

    private func gridColumns(_ n: Int) -> [GridItem] {
        Array(repeating: GridItem(.flexible(), spacing: HubLayout.cardGap), count: max(n, 1))
    }
}

/// Back, computer name with the connection status, monitor switch (wide layouts) and ⟳.
struct HubTopBar: View {
    @ObservedObject var model: AppModel
    let wide: Bool
    let compact: Bool
    let onManageDisplays: () -> Void

    @State private var lastBackTap: TimeInterval?

    var body: some View {
        HStack(spacing: 10) {
            Button(action: handleBackTap) {
                Label("断开并返回", systemImage: "chevron.left")
                    .labelStyle(.iconOnly)
                    .font(.body.weight(.semibold))
                    .frame(width: Theme.Size.hit, height: Theme.Size.hit)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityHint("断开连接，回到电脑列表")

            HStack(spacing: 6) {
                if model.phase == .connected {
                    Circle()
                        .fill(Color.green)
                        .frame(width: 6, height: 6)
                        .accessibilityHidden(true)
                }
                Text(model.activeDevice?.displayName ?? "电脑")
                    .font(.headline)
                    .lineLimit(1)
                HubConnectionStatus(phase: model.phase, telemetry: model.telemetry)
                if model.privacyScreen {
                    HStack(spacing: 3) {
                        Image(systemName: model.privacyPhysical ? "power" : "eye.slash.fill")
                            .font(.caption2.weight(.semibold))
                        Text(model.privacyPhysical ? model.tr("物理熄屏", "Physical") : model.tr("黑屏遮罩", "Overlay"))
                            .font(.caption2.weight(.semibold))
                    }
                    .foregroundStyle(.white)
                    .padding(.horizontal, 6)
                    .padding(.vertical, 2)
                    .background(Color.accentColor, in: Capsule())
                }
            }
            .accessibilityElement(children: .combine)
            .frame(maxWidth: wide ? nil : .infinity)

            if wide && (model.phase == .connected || (model.phase == .paused && !model.monitors.isEmpty)) {
                MonitorPill(model: model, onManage: onManageDisplays)
                    .disabled(model.phase != .connected)
            }
            if wide { Spacer(minLength: 0) }

            Button(action: rotate) {
                Label("切换横竖屏", systemImage: "rotate.right")
                    .labelStyle(.iconOnly)
                    .font(.body)
                    .frame(width: Theme.Size.hit, height: Theme.Size.hit)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityHint("转到另一方向并锁定，断开后恢复自动旋转")
        }
        .padding(.horizontal, compact ? 8 : 10)
        .frame(minHeight: compact ? 42 : 48)
        .onChange(of: model.activeDevice?.id) { _ in lastBackTap = nil }
    }

    private func handleBackTap() {
        let leavesAtOnce: Bool
        switch model.phase {
        case .idle, .disconnected, .error, .waitingConsent:
            leavesAtOnce = true
        case .connecting:
            // The first dial leaves at once, as on Android; a redial of a live session (the
            // picture was already up) keeps the double-tap guard.
            leavesAtOnce = !model.hasFirstFrame
        case .connected, .paused:
            leavesAtOnce = false
        }
        if leavesAtOnce {
            lastBackTap = nil
            model.disconnect()
            return
        }
        let now = ProcessInfo.processInfo.systemUptime
        if let prev = lastBackTap, now - prev <= 2.5 {
            lastBackTap = nil
            model.disconnect()
        } else {
            lastBackTap = now
            model.showToast("再点一次断开并返回电脑列表")
        }
    }

    private func rotate() {
        let scene = UIApplication.shared.connectedScenes.first { $0.activationState == .foregroundActive } as? UIWindowScene
        model.toggleOrientation(in: scene)
    }
}

private struct HubConnectionStatus: View {
    let phase: SessionPhase
    @ObservedObject var telemetry: SessionTelemetry

    var body: some View {
        if !status.isEmpty {
            Text(status)
                .font(.footnote.weight(.medium))
                .monospacedDigit()
                .foregroundStyle(.secondary)
                .lineLimit(1)
        }
    }

    /// "直连 · 12 ms" while live, else the phase (Android's formatConnectionStatus).
    private var status: String {
        switch phase {
        case .connected:
            var parts: [String] = []
            if !telemetry.stats.pathLabel.isEmpty { parts.append(telemetry.stats.pathLabel) }
            if telemetry.stats.rttMs > 0 { parts.append("\(telemetry.stats.rttMs) ms") }
            return parts.isEmpty ? "已连接" : parts.joined(separator: " · ")
        case .waitingConsent: return "等待电脑允许…"
        case .connecting: return "连接中…"
        case .paused: return "等待直连恢复…"
        case .disconnected: return "已断开"
        case .error: return "连接失败"
        case .idle: return ""
        }
    }
}

/// A compact display switcher that also exposes virtual-display management when only one screen exists.
struct MonitorPill: View {
    @ObservedObject var model: AppModel
    let onManage: () -> Void

    var body: some View {
        HStack(spacing: Theme.Spacing.s) {
            if model.monitors.count > 1 {
                ViewThatFits(in: .horizontal) {
                    picker.pickerStyle(.segmented).fixedSize()
                    picker.pickerStyle(.menu)
                }
            }
            Button(action: onManage) {
                Label("管理显示器", systemImage: "display")
                    .labelStyle(.iconOnly)
                    .frame(minWidth: Theme.Size.hit, minHeight: Theme.Size.hit)
            }
            .buttonStyle(.plain)
        }
    }

    private var picker: some View {
        Picker("显示器", selection: selection) {
            ForEach(model.monitors) { m in
                Text(m.shortRes.isEmpty ? m.title : "\(m.title) \(m.shortRes)").tag(m.index)
            }
        }
    }

    private var selection: Binding<Int> {
        Binding(get: { model.currentMonitor }, set: { model.selectMonitor($0) })
    }

}

/// The desktop preview with its status overlay: connecting, loading, hints, paused or a
/// lost connection with 重新连接.
struct HubDesktopTile: View {
    @ObservedObject var model: AppModel
    let radius: CGFloat

    var body: some View {
        // The overlay has its own buttons (取消, 重新连接), so the picture is not a Button itself.
        ZStack {
            HubPreview(model: model, streamSize: model.streamSize, active: model.layer == .hub, outerRadius: radius)
                .accessibilityHidden(true)
            // VoiceOver's element for the picture; taps are handled on the whole tile below.
            Color.clear
                .contentShape(Rectangle())
                .accessibilityElement()
                .accessibilityLabel("电脑桌面预览")
                .accessibilityHint("进入全屏控制整个桌面")
                .accessibilityAddTraits(.isButton)
                .accessibilityHidden(!isLive)
                .accessibilityAction { if isLive { model.enterFullscreen() } }
            if showOverlay {
                overlay
                    .transition(.opacity)
            }
        }
        .clipShape(RoundedRectangle(cornerRadius: radius, style: .continuous))
        // On the whole tile, so the status overlay does not swallow the tap (its own buttons
        // still win); as on Android, a live session opens fullscreen while the picture loads.
        .contentShape(Rectangle())
        .onTapGesture { if isLive { model.enterFullscreen() } }
        .overlay(alignment: .topTrailing) {
            if isLive && model.hasFirstFrame {
                Button(action: model.enterFullscreen) {
                    Label("进入全屏", systemImage: "arrow.up.left.and.arrow.down.right")
                        .labelStyle(.iconOnly)
                        .font(.system(size: 13, weight: .semibold))
                        .foregroundStyle(.white.opacity(0.9))
                        .frame(width: 28, height: 28)
                        .background(Color.black.opacity(0.48), in: Circle())
                        .overlay { Circle().strokeBorder(Color.white.opacity(0.2), lineWidth: 0.6) }
                        .padding(8)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                // Same action as the preview itself, which VoiceOver already offers.
                .accessibilityHidden(true)
            }
        }
        .overlay(alignment: .bottom) {
            if isLive && model.hasFirstFrame && !showOverlay
                && model.hintCode == AppModel.elevatedHintCode && !model.hintMessage.isEmpty
            {
                Text(model.hintMessage)
                    .font(.caption2.weight(.medium))
                    .foregroundStyle(Color(red: 1.0, green: 0.83, blue: 0.50))
                    .multilineTextAlignment(.center)
                    .lineLimit(2)
                    .padding(.horizontal, 10)
                    .padding(.vertical, 5)
                    .background(
                        Capsule()
                            .fill(Color(red: 0.10, green: 0.09, blue: 0.06).opacity(0.85))
                            .overlay(
                                Capsule()
                                    .strokeBorder(Color(red: 1.0, green: 0.78, blue: 0.40).opacity(0.5), lineWidth: 0.75)
                            )
                    )
                    .padding(.horizontal, 10)
                    .padding(.bottom, 8)
                    .allowsHitTesting(false)
                    .transition(.opacity)
            }
        }
        .animation(Theme.Motion.fade, value: showOverlay)
        .animation(Theme.Motion.fade, value: model.hintCode == AppModel.elevatedHintCode)
    }

    private var isLive: Bool { model.phase == .connected && !model.hasNoDisplay }

    private var showOverlay: Bool {
        !isLive || !model.hasFirstFrame || model.hasBlockingHint
    }

    private var overlay: some View {
        ZStack {
            Color(red: 0.05, green: 0.05, blue: 0.063).opacity(0.78)
            VStack(spacing: 10) {
                if model.hasNoDisplay {
                    ViewThatFits(in: .vertical) {
                        NoDisplayHintContent(model: model).fixedSize(horizontal: false, vertical: true)
                        ScrollView { NoDisplayHintContent(model: model) }
                    }
                } else {
                    connectionOverlayContent
                }
            }
            .multilineTextAlignment(.center)
            .padding(.horizontal, 24)
            .environment(\.colorScheme, .dark)
        }
    }

    @ViewBuilder
    private var connectionOverlayContent: some View {
        switch model.phase {
        case .connecting, .waitingConsent:
            ProgressView().tint(.white)
            Text(model.sessionMessage.isEmpty ? "正在连接…" : model.sessionMessage)
                .font(.footnote)
                .foregroundStyle(.white)
            Button("取消", action: model.disconnect)
                .glassButtonStyle()
        case .connected:
            if model.hasBlockingHint {
                Text(model.hintMessage)
                    .font(.footnote)
                    .foregroundStyle(.orange)
            } else {
                ProgressView().tint(.white)
                Text("正在加载画面…")
                    .font(.caption)
                    .foregroundStyle(.white.opacity(0.7))
            }
            if model.canCancelDisplaySwitch {
                Button(model.tr("取消切屏", "Cancel display switch"), action: model.disconnect)
                    .glassButtonStyle()
            }
        case .paused:
            Text(model.sessionMessage.isEmpty ? "等待直连恢复…" : model.sessionMessage)
                .font(.footnote)
                .foregroundStyle(.orange)
            if model.canCancelDisplaySwitch {
                Button(model.tr("取消切屏", "Cancel display switch"), action: model.disconnect)
                    .glassButtonStyle()
            }
        case .disconnected, .error:
            Text(model.sessionMessage.isEmpty ? "连接已断开" : model.sessionMessage)
                .font(.footnote)
                .foregroundStyle(model.phase == .error ? Color.red : Color.white.opacity(0.9))
            Button(action: model.reconnect) {
                Label("重新连接", systemImage: "arrow.clockwise")
            }
            .glassButtonStyle(prominent: true)
        case .idle:
            EmptyView()
        }
    }
}

/// Floating top banner shown on the hub or fullscreen session when a computer asks to remember this device.
struct RememberRequestBanner: View {
    let device: DeviceItem
    let onAgree: () -> Void
    let onRefuse: () -> Void

    private var message: String { "「\(device.displayName)」想记住这台设备" }
    private var subtitle: String { "同意后双方会保存设备信息，以后可从本设备发起连接（是否免确认由电脑端设置决定）" }

    var body: some View {
        HStack(spacing: Theme.Spacing.s) {
            VStack(alignment: .leading, spacing: 2) {
                Text(message)
                    .font(.footnote.weight(.medium))
                    .foregroundStyle(.primary)
                    .lineLimit(2)
                    .fixedSize(horizontal: false, vertical: true)
                Text(subtitle)
                    .font(.caption2)
                    .foregroundStyle(.secondary)
                    .lineLimit(2)
                    .fixedSize(horizontal: false, vertical: true)
            }
            .frame(maxWidth: .infinity, alignment: .leading)

            Button(action: onRefuse) {
                Text("拒绝").frame(minHeight: Theme.Size.hit)
            }
            .font(.subheadline.weight(.medium))
            .buttonStyle(.bordered)

            Button(action: onAgree) {
                Text("同意").frame(minHeight: Theme.Size.hit)
            }
            .font(.subheadline.weight(.medium))
            .buttonStyle(.borderedProminent)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 8)
        .frame(maxWidth: 520)
        .floatingGlass(in: RoundedRectangle(cornerRadius: 18, style: .continuous))
        .accessibilityElement(children: .contain)
        .onAppear {
            UIAccessibility.post(notification: .announcement, argument: "\(message)。\(subtitle)")
        }
    }
}
