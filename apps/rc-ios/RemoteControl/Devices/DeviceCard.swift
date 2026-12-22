import PhotosUI
import SwiftUI
import UniformTypeIdentifiers

/// One computer in the device grid. Content layer: a solid surface card, no glass.
/// The header is the main button (connect, agree, or retry); the ellipsis menu and the
/// context menu hold the remaining device actions.
struct DeviceCard: View {
    let model: AppModel
    let device: DeviceItem

    @State private var composingText = false
    @State private var importing = false
    @State private var pickingPhotos = false
    @State private var photos: [PhotosPickerItem] = []
    @State private var renameOpen = false
    @State private var aliasDraft = ""

    /// Soft drop shadow under the card surface.
    private let shadowOpacity: Double = 0.07
    private let shadowRadius: CGFloat = 10
    private let shadowY: CGFloat = 3

    private var status: DeviceStatus { DeviceStatus(device: device) }

    private var cardShape: RoundedRectangle {
        RoundedRectangle(cornerRadius: Theme.Radius.card, style: .continuous)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: Theme.Spacing.m) {
            HStack(spacing: Theme.Spacing.xxs) {
                Button(action: tap) {
                    DeviceCardHeader(status: status)
                }
                .buttonStyle(CardPressStyle())
                .disabled(status.tapAction == .nothing)
                .accessibilityLabel(status.accessibilityLabel)
                .accessibilityHint(status.accessibilityHint)

                Menu {
                    filesButton
                    DeviceMenuItems(model: model, device: device, onRename: openRename)
                } label: {
                    Label("设备操作", systemImage: "ellipsis")
                        .labelStyle(.iconOnly)
                        .font(.body.bold())
                        .foregroundStyle(.secondary)
                        .frame(width: Theme.Size.hit, height: Theme.Size.hit)
                        .contentShape(Rectangle())
                }
                .accessibilityLabel(Text("\(device.displayName) 的设备操作"))
                .accessibilityInputLabels([Text("设备操作"), Text("\(device.displayName) 设备操作")])
            }

            if status.hasFooter {
                DeviceCardFooter(model: model, status: status)
            }
        }
        .padding(Theme.Spacing.l)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background {
            cardShape
                .fill(Theme.Colors.surface)
                .shadow(color: Color.black.opacity(shadowOpacity), radius: shadowRadius, x: 0, y: shadowY)
        }
        .contentShape(.contextMenuPreview, cardShape)
        .contextMenu {
            filesButton
            DeviceMenuItems(model: model, device: device, onRename: openRename)
        }
        .sheet(isPresented: $composingText) {
            SendTextSheet(model: model, device: device)
        }
        .fileImporter(isPresented: $importing, allowedContentTypes: [.data, .folder], allowsMultipleSelection: true) { result in
            do { FileTransfers.shared.send(to: device.id, urls: try result.get(), model: model) }
            catch { model.showToast(error.localizedDescription) }
        }
        .photosPicker(isPresented: $pickingPhotos, selection: $photos, matching: .any(of: [.images, .videos]))
        .onChange(of: photos) { items in
            guard !items.isEmpty else { return }
            photos = []
            FileTransfers.shared.send(to: device.id, photos: items, model: model)
        }
        .alert(model.tr("修改备注名", "Rename Device"), isPresented: $renameOpen) {
            TextField(model.tr("备注名（留空恢复默认）", "Custom name (leave empty for default)"), text: $aliasDraft)
            Button(model.tr("保存", "Save")) {
                model.rename(device, alias: aliasDraft)
            }
            if !device.name.isEmpty {
                Button(model.tr("恢复默认名称", "Reset to Default")) {
                    model.rename(device, alias: "")
                }
            }
            Button(model.tr("取消", "Cancel"), role: .cancel) {}
        } message: {
            Text(model.tr("仅在本设备显示，不会修改电脑自身的设备名。", "Shown only on this device; does not change the computer's own name."))
        }
    }

    private var notOnlineToast: String {
        if device.status == "offline" {
            return model.tr("目标电脑未在线，请开机后再发", "Computer offline. Turn it on before sending.")
        }
        return model.tr("当前未连上目标电脑，请稍后重试", "Not connected to this computer yet. Try again.")
    }

    @ViewBuilder private var filesButton: some View {
        Button {
            if device.isOnline { importing = true }
            else { model.showToast(notOnlineToast) }
        } label: {
            Label(model.tr("发文件", "Send Files"), systemImage: "doc")
        }
        Button {
            if device.isOnline { composingText = true }
            else { model.showToast(notOnlineToast) }
        } label: {
            Label(model.tr("发文字", "Send Text"), systemImage: "textformat")
        }
        if device.isOnline {
            Button { pickingPhotos = true } label: {
                Label(model.tr("发照片或视频", "Send Photos or Videos"), systemImage: "photo")
            }
        }
    }

    private func openRename() {
        aliasDraft = device.name
        renameOpen = true
    }

    private func tap() {
        switch status.tapAction {
        case .agree: model.agreeRemember(device)
        case .connect: model.connect(device)
        case .retry: model.retry(device)
        case .nothing: break
        }
    }
}

private struct SendTextSheet: View {
    let model: AppModel
    let device: DeviceItem
    @Environment(\.dismiss) private var dismiss
    @FocusState private var focused: Bool
    @State private var draft = ""

    var body: some View {
        NavigationStack {
            let invalid = draft.utf8.count > 64 * 1024 || draft.contains("\0")
            VStack(alignment: .leading) {
                TextField(model.tr("输入文字或链接", "Enter text or a link"), text: $draft, axis: .vertical)
                    .lineLimit(4...8)
                    .textFieldStyle(.roundedBorder)
                    .focused($focused)
                if invalid {
                    Text(model.tr("请输入有效文字，最多 64 KiB", "Enter valid text up to 64 KiB"))
                        .font(.caption).foregroundStyle(.red)
                }
                Spacer()
            }
            .padding()
            .navigationTitle(model.tr("发文字给 \(device.displayName)", "Send text to \(device.displayName)"))
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button(model.tr("取消", "Cancel")) { dismiss() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button(model.tr("发送", "Send")) {
                        if FileTransfers.shared.sendText(draft, to: device.id, model: model) { dismiss() }
                    }
                    .disabled(invalid || draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                }
            }
            .task { focused = true }
        }
        .presentationDetents([.medium, .large])
    }
}
