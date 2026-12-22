import CoreTransferable
import SwiftUI
import UniformTypeIdentifiers

private enum ClipboardTransferError: Error {
    case empty
    case unsupportedImage
}

/// Transferable wrapper for iOS 16+ `PasteButton` so both plain text and images can be sent
/// directly to the host without triggering an iOS paste confirmation alert.
private struct ClipboardTransferItem: Transferable {
    let payload: ClipboardPayload

    static var transferRepresentation: some TransferRepresentation {
        DataRepresentation(importedContentType: .utf8PlainText) { data in
            let text = String(decoding: data, as: UTF8.self)
            guard !text.isEmpty else { throw ClipboardTransferError.empty }
            return ClipboardTransferItem(payload: .text(text))
        }
        DataRepresentation(importedContentType: .plainText) { data in
            let text = String(decoding: data, as: UTF8.self)
            guard !text.isEmpty else { throw ClipboardTransferError.empty }
            return ClipboardTransferItem(payload: .text(text))
        }
        DataRepresentation(importedContentType: .png) { data in
            guard let png = ClipboardBridge.normalizeImageDataToPng(data) else {
                throw ClipboardTransferError.unsupportedImage
            }
            return ClipboardTransferItem(payload: .png(png))
        }
        DataRepresentation(importedContentType: .image) { data in
            guard let png = ClipboardBridge.normalizeImageDataToPng(data) else {
                throw ClipboardTransferError.unsupportedImage
            }
            return ClipboardTransferItem(payload: .png(png))
        }
    }
}

/// Session options section for bidirectional clipboard sync with the connected computer.
struct SessionClipboardSection: View {
    @ObservedObject var model: AppModel

    var body: some View {
        Section {
            Toggle(isOn: syncBinding) {
                Label(model.tr("剪贴板双向同步", "Clipboard Sync"), systemImage: "doc.on.clipboard")
            }
            if model.clipboardSyncEnabled {
                Toggle(isOn: autoPushBinding) {
                    Label(model.tr("切回前台自动发送到电脑", "Auto-Send on Foreground"), systemImage: "arrow.up.doc")
                }
            }
            HStack {
                Label(model.tr("发送本机剪贴板到电脑", "Send to \(model.hostShortName)"), systemImage: "paperplane")
                Spacer()
                PasteButton(payloadType: ClipboardTransferItem.self) { items in
                    if let first = items.first {
                        model.sendClipboardFromPasteButton(first.payload)
                    }
                }
                .labelStyle(.titleAndIcon)
                .controlSize(.small)
            }
        } header: {
            Text(model.tr("剪贴板", "Clipboard"))
        } footer: {
            Text(footerText)
        }
    }

    private var syncBinding: Binding<Bool> {
        Binding(get: { model.clipboardSyncEnabled }, set: { model.setClipboardSyncEnabled($0) })
    }

    private var autoPushBinding: Binding<Bool> {
        Binding(get: { model.clipboardAutoPush }, set: { model.setClipboardAutoPush($0) })
    }

    private var footerText: String {
        if let status = model.lastClipboardStatus {
            return status.label(isEnglish: model.isEnglish, host: model.hostShortName)
        }
        if model.clipboardSyncEnabled {
            return model.tr(
                "支持与电脑双向同步文字和图片。点击上方「粘贴」按钮可直接发送本机剪贴板，不会弹出系统权限确认框。",
                "Syncs text and images both ways. Tap Paste above to send immediately without an iOS permission prompt."
            )
        }
        return model.tr(
            "自动同步已关闭；仍可点击上方「粘贴」按钮手动发送到电脑。",
            "Auto-sync is off; you can still tap Paste above to send manually."
        )
    }
}
