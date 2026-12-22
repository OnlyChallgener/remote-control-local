import SwiftUI
import UIKit

/// Device name, connection preferences, primary relay, network check and app info.
struct SettingsSheet: View {
    @ObservedObject var model: AppModel
    @Environment(\.dismiss) private var dismiss
    @State private var name = ""
    @State private var saved = false
    @State private var idCopied = false
    @State private var showAddRelay = false
    @State private var relayToRemove: OwnRelay?
    @FocusState private var nameFocused: Bool
    @AppStorage(AppAppearance.storageKey) private var appearance = AppAppearance.system

    private var relayOnlyBinding: Binding<Bool> {
        Binding(get: { model.relayOnly }, set: { model.setRelayOnly($0) })
    }

    private var touchModeBinding: Binding<TouchMode> {
        Binding(get: { model.defaultTouchMode }, set: { model.setDefaultTouchMode($0) })
    }

    private var languageBinding: Binding<AppLanguage> {
        Binding(get: { model.appLanguage }, set: { model.setAppLanguage($0) })
    }

    private var shortLocalId: String {
        let id = model.localDeviceId
        guard id.count > 18 else { return id }
        return "\(id.prefix(8))…\(id.suffix(8))"
    }

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    LabeledContent {
                        TextField(model.modelName, text: $name)
                            .multilineTextAlignment(.trailing)
                            .focused($nameFocused)
                            .onSubmit(save)
                            .submitLabel(.done)
                            .accessibilityLabel(model.tr("设备名称", "Device Name"))
                            .accessibilityHint("留空时使用 \(model.modelName)")
                    } label: {
                        Label(model.tr("设备名称", "Device Name"), systemImage: "ipad.and.iphone")
                    }
                    if !model.localDeviceId.isEmpty {
                        LabeledContent {
                            HStack(spacing: Theme.Spacing.s) {
                                Text(shortLocalId)
                                    .font(.system(.footnote, design: .monospaced))
                                    .foregroundStyle(.secondary)
                                    .lineLimit(1)
                                Button(idCopied ? model.tr("已复制", "Copied") : model.tr("复制", "Copy")) {
                                    UIPasteboard.general.string = model.localDeviceId
                                    idCopied = true
                                    UIAccessibility.post(notification: .announcement, argument: model.tr("已复制完整本机 ID", "Copied full device ID"))
                                }
                                .buttonStyle(.bordered)
                                .controlSize(.small)
                                .disabled(idCopied)
                            }
                        } label: {
                            Label(model.tr("本机 ID", "Device ID"), systemImage: "number")
                        }
                    }
                } header: {
                    Text(model.tr("本机", "This Device"))
                } footer: {
                    Text(saved ? model.tr("已保存设备名称", "Device name saved") : model.tr("电脑上看到的这台设备的名称，最多 \(AppModel.maxNameLength) 个字，留空则使用设备型号", "Name shown to computers (up to \(AppModel.maxNameLength) chars; leave empty for model name)"))
                }

                Section(model.tr("外观与语言", "Appearance & Language")) {
                    Picker(selection: $appearance) {
                        Text(model.tr("跟随系统", "System")).tag(AppAppearance.system)
                        Text(model.tr("浅色", "Light")).tag(AppAppearance.light)
                        Text(model.tr("深色", "Dark")).tag(AppAppearance.dark)
                    } label: {
                        Label(model.tr("主题", "Theme"), systemImage: "circle.lefthalf.filled")
                    }
                    Picker(selection: languageBinding) {
                        ForEach(AppLanguage.allCases) { lang in
                            Text(lang.label(isEnglish: model.isEnglish)).tag(lang)
                        }
                    } label: {
                        Label(model.tr("语言", "Language"), systemImage: "globe")
                    }
                }

                Section {
                    if model.ownRelayCount > 0 {
                        Toggle(isOn: relayOnlyBinding) {
                            Label("只走中转", systemImage: "arrow.triangle.branch")
                        }
                    }
                    Picker(selection: touchModeBinding) {
                        Text("触控板").tag(TouchMode.trackpad)
                        Text("直触").tag(TouchMode.direct)
                    } label: {
                        Label("默认触控模式", systemImage: "hand.point.up.left")
                    }
                } header: {
                    Text("连接")
                } footer: {
                    Text(connectionFooter)
                }

                Section {
                    Toggle(isOn: Binding(get: { model.audioEnabled }, set: model.setAudioEnabled)) {
                        Label("允许播放电脑声音", systemImage: "speaker.wave.2")
                    }
                } header: {
                    Text("声音")
                } footer: {
                    Text("开启后可在远程会话中调节本机播放音量。关闭不影响电脑自身的音量。")
                }

                Section {
                    Toggle(isOn: Binding(get: { model.clipboardSyncEnabled }, set: model.setClipboardSyncEnabled)) {
                        Label(model.tr("剪贴板双向同步", "Clipboard Sync"), systemImage: "doc.on.clipboard")
                    }
                    if model.clipboardSyncEnabled {
                        Toggle(isOn: Binding(get: { model.clipboardAutoPush }, set: model.setClipboardAutoPush)) {
                            Label(model.tr("切回前台自动发送到电脑", "Auto-Send on Foreground"), systemImage: "arrow.up.doc")
                        }
                    }
                } header: {
                    Text(model.tr("剪贴板", "Clipboard"))
                } footer: {
                    Text(model.tr(
                        "与电脑双向同步文字和图片。若不希望 iOS 每次询问粘贴权限，可在系统「设置 → Remote Control → 从其他 App 粘贴」中设为「允许」。",
                        "Syncs text and images both ways. To skip iOS paste prompts, set Paste from Other Apps to Allow in iOS Settings."
                    ))
                }

                ownRelaysSection

                NetworkCheckSection(model: model)

                Section(model.tr("关于", "About")) {
                    LabeledContent {
                        Text(Self.version)
                    } label: {
                        Label(model.tr("版本", "Version"), systemImage: "info.circle")
                    }
                    UpdateCheckRow(model: model)
                }
            }
            .navigationTitle(model.tr("设置", "Settings"))
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button(model.tr("完成", "Done"), action: saveAndClose)
                }
            }
            .onAppear { name = model.customName }
            // One-parameter onChange: the iOS 17 variants are unavailable on the iOS 16 target.
            .onChange(of: name) { value in
                if value.count > AppModel.maxNameLength {
                    name = String(value.prefix(AppModel.maxNameLength))
                }
                saved = false
            }
            .onChange(of: nameFocused) { focused in
                if !focused { save() }
            }
            .task(id: saved) {
                guard saved else { return }
                try? await Task.sleep(nanoseconds: 1_500_000_000)
                if !Task.isCancelled { saved = false }
            }
            .task(id: idCopied) {
                guard idCopied else { return }
                try? await Task.sleep(nanoseconds: 1_500_000_000)
                if !Task.isCancelled { idCopied = false }
            }
            .sheet(isPresented: $showAddRelay) {
                AddDeviceSheet(model: model).modifier(AppAppearanceModifier())
            }
            .confirmationDialog(
                "移除自建中转",
                isPresented: Binding(
                    get: { relayToRemove != nil },
                    set: { if !$0 { relayToRemove = nil } }
                ),
                titleVisibility: .visible,
                presenting: relayToRemove
            ) { relay in
                Button(model.tr("移除 \(relayDisplayName(relay))", "Remove \(relayDisplayName(relay))"), role: .destructive) {
                    model.removeOwnRelay(relay.url)
                    relayToRemove = nil
                }
                Button(model.tr("取消", "Cancel"), role: .cancel) {
                    relayToRemove = nil
                }
            } message: { _ in
                Text(model.tr(
                    "将从本机中转列表移除（电脑端提供的邀请线路仍可能使用它），可随时重新粘贴中转码添加。",
                    "Removes this server from your relay list (peer-provided invite routes may still use it). You can add it again anytime."
                ))
            }
        }
        // Swiping the sheet away or tapping outside it saves too, as Android commits on blur.
        .onDisappear(perform: save)
    }

    private var connectionFooter: String {
        let touch = model.tr(
            "触控板：像笔记本触控板一样移动光标；直触：点哪按哪。",
            "Trackpad: move the cursor like a laptop trackpad; Direct: tap where you want to click."
        )
        return model.ownRelayCount > 0
            ? model.tr(
                "只走中转：优先经自建中转连接（未设首选且中转不可用时自动切回自动线路；设首选后可锁定测试）。",
                "Relay Only: prefers private relays (falls back to Auto if unreachable unless a primary relay is set to lock it). "
            ) + touch
            : touch
    }

    /// Configured self-hosted relays: toggle primary, remove a relay, or add a new relay code.
    private var ownRelaysSection: some View {
        let hasPrimary = model.ownRelays.contains { $0.primary }
        return Section {
            ForEach(model.ownRelays) { relay in
                ownRelayRow(relay)
            }
            Button {
                showAddRelay = true
            } label: {
                Label(model.tr("添加中转服务器", "Add Relay Server"), systemImage: "plus")
            }
        } header: {
            Text(model.tr("自建中转", "Private Relays"))
        } footer: {
            Text(ownRelaysFooter(hasPrimary: hasPrimary))
        }
    }

    private func ownRelaysFooter(hasPrimary: Bool) -> String {
        if model.ownRelays.isEmpty {
            return model.tr(
                "直连受阻时走自建中转；粘贴 rcr1… 中转码即可添加",
                "Used when direct connection fails; paste an rcr1… relay code to add one"
            )
        }
        if hasPrimary {
            return model.tr(
                "走中转时固定走首选；它不可用时自动换到别的中转，恢复稳定后再换回。和「只走中转」一起用可锁定这台中转测试",
                "Uses the primary relay first; fails over if unreachable and switches back once stable. Pair with Relay Only to lock onto it for testing."
            )
        }
        return model.tr(
            "直连受阻时走中转；未设首选时每次连接自动选最快的自建中转，线路变慢时中途切换",
            "Used when direct connection fails; automatically picks the fastest private relay and switches if it slows down"
        )
    }

    private func relayDisplayName(_ relay: OwnRelay) -> String {
        relay.host.isEmpty ? relay.url : relay.host
    }

    private func ownRelayRow(_ relay: OwnRelay) -> some View {
        let title = relayDisplayName(relay)
        return HStack(spacing: Theme.Spacing.s) {
            VStack(alignment: .leading, spacing: 2) {
                Text(title)
                    .font(.system(.subheadline, design: .monospaced))
                    .foregroundStyle(.primary)
                    .lineLimit(1)
                    .truncationMode(.middle)
                Text(relay.primary ? model.tr("首选", "Primary") : model.tr("自动择优", "Auto"))
                    .font(.footnote)
                    .foregroundStyle(relay.primary ? Color.accentColor : .secondary)
            }
            Spacer(minLength: Theme.Spacing.s)
            Button(relay.primary ? model.tr("取消首选", "Unset Primary") : model.tr("设为首选", "Set Primary")) {
                model.setPrimaryRelay(relay.primary ? "" : relay.url)
            }
            .buttonStyle(.bordered)
            .controlSize(.small)
            .accessibilityLabel(relay.primary
                                ? model.tr("取消首选 \(title)", "Unset \(title) as primary")
                                : model.tr("将 \(title) 设为首选", "Set \(title) as primary"))

            Button(role: .destructive) {
                relayToRemove = relay
            } label: {
                Image(systemName: "trash")
                    .frame(width: 28, height: 28)
            }
            .buttonStyle(.borderless)
            .foregroundStyle(.secondary)
            .accessibilityLabel(model.tr("删除中转 \(title)", "Remove relay \(title)"))
        }
        .swipeActions(edge: .trailing, allowsFullSwipe: false) {
            Button(role: .destructive) {
                relayToRemove = relay
            } label: {
                Label(model.tr("删除", "Remove"), systemImage: "trash")
            }
        }
    }

    /// Saves the name; "已保存" shows only when it really changed.
    private func save() {
        let before = model.customName
        model.setDeviceName(name)
        if model.customName != before { saved = true }
        // Show what was stored (trimmed, tabs removed, cut to the limit).
        if name != model.customName && !(model.customName.isEmpty && name == model.modelName) {
            name = model.customName
        }
    }

    private func saveAndClose() {
        save()
        dismiss()
    }

    private static var version: String {
        let v = Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "?"
        let b = Bundle.main.object(forInfoDictionaryKey: "CFBundleVersion") as? String ?? "?"
        return "\(v) (\(b))"
    }
}

/// Read-only network check (IPv6, NAT, relays), collapsible with a copyable report.
struct NetworkCheckSection: View {
    @ObservedObject var model: AppModel
    @State private var copied = false
    @State private var collapsed = false

    private var hasItems: Bool {
        if case .done(let report) = model.networkCheck { return !report.checks.isEmpty }
        return false
    }

    var body: some View {
        Section {
            HStack(spacing: Theme.Spacing.m) {
                Label {
                    VStack(alignment: .leading, spacing: 2) {
                        Text(model.tr("网络检测", "Network Diagnostics"))
                        Text(statusLine)
                            .font(.footnote)
                            .foregroundStyle(statusColor)
                    }
                } icon: {
                    Image(systemName: "stethoscope")
                }
                Spacer(minLength: 0)
                actions
            }
            if model.localNetworkDenied {
                localNetworkRow
            }
            if case .done(let report) = model.networkCheck, !collapsed {
                ForEach(report.checks) { item in
                    checkRow(item)
                }
                if !report.plainText.isEmpty {
                    HStack {
                        Spacer()
                        Button(copied ? model.tr("已复制", "Copied") : model.tr("复制诊断报告", "Copy Report"), action: copyReport)
                            .buttonStyle(.bordered)
                            .disabled(copied)
                    }
                }
            }
        } header: {
            Text(model.tr("网络", "Network"))
        } footer: {
            Text(model.tr(
                "仅作只读检测，不会修改这台设备的网络设置；连不上或延迟高时可复制诊断报告排查",
                "Read-only diagnostics; never changes device network settings. Copy the report for troubleshooting if needed."
            ))
        }
        .onChange(of: model.networkCheck) { phase in
            if case .running = phase {
                collapsed = false
                copied = false
            }
        }
        .task(id: copied) {
            guard copied else { return }
            do {
                try await Task.sleep(nanoseconds: 1_600_000_000)
                copied = false
            } catch {
                // A new report or dismissal cancels the confirmation.
            }
        }
    }

    @ViewBuilder
    private var actions: some View {
        switch model.networkCheck {
        case .idle:
            Button(model.tr("开始检测", "Run Check")) { model.runNetworkCheck() }
                .buttonStyle(.bordered)
        case .running:
            ProgressView()
                .accessibilityHidden(true)
        case .done:
            HStack(spacing: Theme.Spacing.s) {
                if hasItems {
                    Button {
                        withAnimation(Theme.Motion.quick) { collapsed.toggle() }
                    } label: {
                        Text(collapsed ? model.tr("展开", "Show") : model.tr("收起", "Hide"))
                    }
                    .buttonStyle(.bordered)
                    .accessibilityLabel(collapsed ? model.tr("展开诊断详情", "Show diagnostics") : model.tr("收起诊断详情", "Hide diagnostics"))
                }
                Button(model.tr("重测", "Retest")) { model.runNetworkCheck() }
                    .buttonStyle(.bordered)
                    .accessibilityLabel(model.tr("重新检测", "Run diagnostics again"))
            }
        case .failed:
            Button(model.tr("重试", "Retry")) { model.runNetworkCheck() }
                .buttonStyle(.bordered)
        }
    }

    private var statusLine: String {
        switch model.networkCheck {
        case .idle:
            return model.tr("检测当前网络、IPv6、NAT 与中转连通性", "Check network, IPv6, NAT, and relay reachability")
        case .running:
            return model.tr("正在检测，约 3–5 秒…", "Running diagnostics (~3–5s)…")
        case .done(let report):
            let sec = String(format: "%.1f", Double(report.elapsedMs) / 1000)
            let base = if model.localNetworkDenied && report.level == .ok {
                model.tr("本地网络权限未开启（局域网直连受限）", "Local Network permission is off (LAN limited)")
            } else if model.localNetworkDenied {
                "\(report.summary) · " + model.tr("本地网络权限未开启", "Local Network off")
            } else {
                report.summary
            }
            return "\(base) · \(sec) " + model.tr("秒", "s")
        case .failed(let message):
            return model.tr("检测失败：\(message)", "Failed: \(message)")
        }
    }

    /// The app toast lives on the session screen, so the copy confirms here instead.
    private func copyReport() {
        model.copyNetworkReport()
        copied = true
        UIAccessibility.post(notification: .announcement, argument: model.tr("已复制诊断报告", "Diagnostic report copied"))
    }

    /// iOS-only check: Local Network access (the shared engine cannot see it).
    private var localNetworkRow: some View {
        VStack(alignment: .leading, spacing: 3) {
            HStack(alignment: .firstTextBaseline) {
                Image(systemName: Self.symbol(.warn))
                    .foregroundStyle(Self.color(.warn))
                    .accessibilityLabel(Self.levelName(.warn))
                Text(model.tr("本地网络权限", "Local Network Permission"))
                Spacer(minLength: Theme.Spacing.s)
                Text(model.tr("未开启", "Off"))
                    .foregroundStyle(.secondary)
            }
            Text(model.tr(
                "局域网发现和同一网络下的直连都会失败。请在「设置 › 隐私与安全性 › 本地网络」中打开 Remote Control。",
                "LAN discovery and same-network direct connections will fail. Enable Remote Control in Settings › Privacy & Security › Local Network."
            ))
                .font(.footnote)
                .foregroundStyle(.secondary)
            Button(model.tr("前往设置", "Open Settings"), action: model.openAppSettings)
                .buttonStyle(.bordered)
        }
    }

    private var statusColor: Color {
        switch model.networkCheck {
        case .done(let report):
            if model.localNetworkDenied && report.level == .ok {
                return Self.color(.warn)
            }
            return Self.color(report.level)
        case .failed: return .red
        default: return .secondary
        }
    }

    private func checkRow(_ item: NetworkCheckItem) -> some View {
        VStack(alignment: .leading, spacing: 3) {
            HStack(alignment: .firstTextBaseline) {
                Image(systemName: Self.symbol(item.level))
                    .foregroundStyle(Self.color(item.level))
                    .accessibilityLabel(Self.levelName(item.level))
                Text(item.title)
                Spacer(minLength: Theme.Spacing.s)
                Text(item.value)
                    .foregroundStyle(.secondary)
                    .multilineTextAlignment(.trailing)
            }
            if !item.detail.isEmpty {
                Text(item.detail)
                    .font(.footnote)
                    .foregroundStyle(.secondary)
            }
        }
        .accessibilityElement(children: .combine)
    }

    static func color(_ level: NetworkCheckLevel) -> Color {
        switch level {
        case .ok: return .green
        case .info: return .secondary
        case .warn: return .orange
        case .error: return .red
        }
    }

    static func symbol(_ level: NetworkCheckLevel) -> String {
        switch level {
        case .ok: return "checkmark.circle.fill"
        case .info: return "info.circle.fill"
        case .warn: return "exclamationmark.triangle.fill"
        case .error: return "xmark.octagon.fill"
        }
    }

    static func levelName(_ level: NetworkCheckLevel) -> String {
        switch level {
        case .ok: return "正常"
        case .info: return "信息"
        case .warn: return "注意"
        case .error: return "异常"
        }
    }
}

/// Manual check against GitHub Releases (`ios-v*` tags); opens the release page in Safari to
/// download the latest IPA for sideloading.
struct UpdateCheckRow: View {
    @ObservedObject var model: AppModel
    @Environment(\.openURL) private var openURL

    var body: some View {
        HStack(spacing: Theme.Spacing.m) {
            Label {
                VStack(alignment: .leading, spacing: 2) {
                    Text("检查更新")
                    Text(statusText)
                        .font(.footnote)
                        .foregroundStyle(statusColor)
                }
            } icon: {
                Image(systemName: "arrow.down.circle")
            }
            Spacer(minLength: 0)
            actionButton
        }
    }

    @ViewBuilder
    private var actionButton: some View {
        switch model.updatePhase {
        case .idle, .upToDate:
            Button("检查") { model.checkForUpdates() }
                .buttonStyle(.bordered)
        case .checking:
            ProgressView()
                .accessibilityHidden(true)
        case .available(let release):
            Button("前往下载") { openURL(release.htmlURL) }
                .buttonStyle(.borderedProminent)
        case .failed:
            Button("重试") { model.checkForUpdates() }
                .buttonStyle(.bordered)
        }
    }

    private var statusText: String {
        switch model.updatePhase {
        case .idle: return "手动检查 GitHub 最新版本"
        case .checking: return "正在检查更新…"
        case .upToDate: return "已是最新版本"
        case .available(let release): return "发现新版本 v\(release.version)"
        case .failed(let message): return message
        }
    }

    private var statusColor: Color {
        switch model.updatePhase {
        case .available: return .accentColor
        case .upToDate: return .green
        case .failed: return .red
        default: return .secondary
        }
    }
}
