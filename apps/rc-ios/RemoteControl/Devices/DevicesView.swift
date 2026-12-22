import SwiftUI

/// Computer list: LAN computers appear by themselves, others are added with a code.
/// Content layer: solid cards on the canvas color; the only glass is the system bar.
struct DevicesView: View {
    @ObservedObject var model: AppModel
    @ObservedObject private var files = FileTransfers.shared
    @State private var showAdd = false
    @State private var showSettings = false
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private var available: [DeviceItem] {
        model.devices.filter { DeviceStatus(device: $0).isAvailable }
    }

    private var offline: [DeviceItem] {
        model.devices.filter { !DeviceStatus(device: $0).isAvailable }
    }

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: Theme.Spacing.xxl) {
                    if let err = model.initError {
                        InitErrorBanner(message: err)
                    }
                    if model.localNetworkDenied {
                        LocalNetworkBanner(onOpenSettings: model.openAppSettings)
                    }
                    let offers = model.devices.compactMap { device -> FileOffer? in
                        if let transfer = files.receiving[device.id] { return transfer.offer }
                        guard device.isOnline, let offer = files.pending[device.id], !offer.confirm else { return nil }
                        return offer
                    }
                    if !offers.isEmpty || !files.received.isEmpty || !files.texts.isEmpty {
                        FileInbox(model: model, offers: offers)
                    }
                    availableSection
                    if !offline.isEmpty {
                        offlineSection
                    }
                }
                .padding(.horizontal, Theme.Spacing.xl)
                .padding(.vertical, Theme.Spacing.m)
                .animation(reduceMotion ? nil : Theme.Motion.gentle, value: model.devices)
            }
            .background {
                Theme.Colors.canvas.ignoresSafeArea()
            }
            .refreshable { model.refreshLan() }
            .navigationTitle("Remote Control")
            .navigationBarTitleDisplayMode(.large)
            .modifier(NavigationSubtitleModifier(subtitle: navigationSubtitle))
            .toolbar {
                ToolbarItemGroup(placement: .primaryAction) {
                    Button(action: scan) {
                        Label("扫描局域网", systemImage: "arrow.clockwise")
                    }
                    Button(action: openAdd) {
                        Label("添加电脑或中转", systemImage: "plus")
                    }
                    .accessibilityHint("扫描二维码或粘贴连接码、中转码")
                    Button(action: openSettings) {
                        Label("设置", systemImage: "gearshape")
                    }
                }
            }
            .sheet(isPresented: $showAdd) {
                AddDeviceSheet(model: model).modifier(AppAppearanceModifier())
            }
            .sheet(isPresented: $showSettings) {
                SettingsSheet(model: model).modifier(AppAppearanceModifier())
            }
        }
        // Engine notices (remember refused, removed by a computer…) also show on this layer.
        .overlay { SessionToast(message: model.toast) }
    }

    // A handful of section helpers that belong to `body`; each is a header plus one view.

    private var availableSection: some View {
        VStack(alignment: .leading, spacing: Theme.Spacing.m) {
            DeviceSectionHeader(title: "可用电脑", count: available.count)
            if available.isEmpty {
                ScanningCard(state: emptyState, hint: emptyHint, onAdd: openAdd)
            } else {
                DeviceGrid(model: model, devices: available)
            }
        }
    }

    private var offlineSection: some View {
        VStack(alignment: .leading, spacing: Theme.Spacing.m) {
            DeviceSectionHeader(title: "离线", count: offline.count)
            DeviceGrid(model: model, devices: offline)
        }
    }

    // MARK: - Text

    /// Scanning only when a scan can find something; otherwise a static empty state.
    private var emptyState: ScanningCard.Kind {
        if model.initError != nil { return .engineDown }
        if !model.hasLanTargets { return .noLan }
        if model.localNetworkDenied { return .lanDenied }
        return offline.isEmpty ? .scanning : .nothingOnline
    }

    private var emptyHint: String {
        let extra = model.ownRelayCount > 0 ? " · 已配置 \(model.ownRelayCount) 个自建中转" : ""
        switch emptyState {
        case .scanning, .nothingOnline:
            return "同一局域网的电脑会自动出现；远程连接请点右上角 +\(extra)"
        case .lanDenied:
            return "请在「设置 › 隐私与安全性 › 本地网络」中允许本地网络权限；远程连接请点右上角 +\(extra)"
        case .noLan, .engineDown:
            return "远程连接请点右上角 +\(extra)"
        }
    }

    /// For example "2 台在线 · 本机 ab12cd34ef" (iOS 26 and later only).
    private var navigationSubtitle: String {
        let onlineCount = model.devices.filter { $0.isOnline }.count
        let online = onlineCount > 0 ? "\(onlineCount) 台在线" : "暂无在线电脑"
        if model.localDeviceId.isEmpty {
            return online
        }
        return "\(online) · 本机 \(model.localDeviceId.prefix(10))"
    }

    // MARK: - Actions

    private func scan() { model.refreshLan() }
    private func openAdd() { showAdd = true }
    private func openSettings() { showSettings = true }
}
