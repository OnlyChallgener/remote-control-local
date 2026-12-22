import Darwin
import PhotosUI
import QuickLook
import SwiftUI

struct FileOffer: Decodable, Identifiable {
    let peer, batch: String
    let count: Int
    let bytes: UInt64
    let confirm: Bool
    let textCount: Int
    let textPreview: String?
    var id: String { batch }

    func summary(model: AppModel) -> String {
        let name = model.devices.first { $0.id == peer }?.displayName ?? String(peer.prefix(8))
        if let preview = textPreview, count == textCount {
            return model.tr("\(name) 发来文字", "Text from \(name)") + "\n" + preview
        }
        let size = ByteCountFormatter.string(fromByteCount: Int64(clamping: bytes), countStyle: .file)
        let summary = model.tr("\(name) · 待收 \(count) 项 · \(size)", "\(name) · \(count) pending · \(size)")
        return summary + (textPreview.map { "\n" + $0 } ?? "")
    }
}

struct ReceivedText: Identifiable {
    let peer, job, offer, text: String
    var receiptFailed = false
    var id: String { job + offer }

    var link: URL? {
        guard !text.contains("\\"), text.rangeOfCharacter(from: .whitespacesAndNewlines.union(.controlCharacters)) == nil else { return nil }
        let encoded = text.addingPercentEncoding(withAllowedCharacters: CharacterSet(charactersIn: "\u{0021}"..."\u{007E}")) ?? text
        guard let parts = URLComponents(string: encoded), let scheme = parts.scheme?.lowercased(),
              (scheme == "http" || scheme == "https"), let host = parts.host, !host.isEmpty,
              parts.user == nil, parts.password == nil, (1...65535).contains(parts.port ?? 1) else { return nil }
        return parts.url
    }
}

final class FileTransfers: ObservableObject {
    static let shared = FileTransfers()
    private struct TextPayload: Decodable { let id, text: String }
    private struct Job: Decodable {
        let id, state: String
        let paths: [String]?
        let texts: [TextPayload]?
        let error: String?
    }
    private struct Update: Decodable { let peer: String; let jobs: [Job] }
    @Published private(set) var pending: [String: FileOffer] = [:]
    @Published private(set) var receiving: [String: (id: String, offer: FileOffer)] = [:]
    @Published var received: [URL] = []
    @Published private(set) var texts: [ReceivedText] = []
    private var uploads: [String: [PickedFile]] = [:]
    private var albumImport: Task<Void, Never>?
    private let bridge = RcBridge.shared
    private static let downloads = URL.documentsDirectory.appendingPathComponent("RemoteControl", isDirectory: true)
    private let partialCleanup = Task.detached(priority: .utility) { [directory = FileTransfers.downloads] in
        let fm = FileManager.default
        guard fm.fileExists(atPath: directory.path) else { return }
        do {
            let keys: Set<URLResourceKey> = [.fileResourceTypeKey]
            guard try directory.resourceValues(forKeys: keys).fileResourceType == .directory else { return }
            for file in try fm.contentsOfDirectory(at: directory, includingPropertiesForKeys: [.fileResourceTypeKey])
                where file.lastPathComponent.range(of: #"\A\.[0-9a-f]{32}\.rcpart\z"#, options: .regularExpression) != nil {
                guard try file.resourceValues(forKeys: keys).fileResourceType == .regular else { continue }
                if unlink(file.path) != 0 { NSLog("Partial file cleanup failed (%d)", errno) }
            }
        } catch { NSLog("Transfer cache cleanup failed (%ld)", (error as NSError).code) }
    }

    private func post(_ action: (String) -> Bool, _ fields: [String: Any], failure: String, model: AppModel) -> Bool {
        do {
            let data = try JSONSerialization.data(withJSONObject: fields)
            if action(String(decoding: data, as: UTF8.self)) { return true }
            model.showToast(failure)
        } catch { model.showToast(error.localizedDescription) }
        return false
    }

    func receiveOffer(_ json: String, model: AppModel) {
        guard let offer = try? JSONDecoder().decode(FileOffer.self, from: Data(json.utf8)) else { return }
        if offer.count == 0 {
            pending[offer.peer] = nil
        } else if pending[offer.peer]?.batch != offer.batch {
            pending[offer.peer] = offer
            pullTextIfNeeded(offer.peer, model: model)
        }
    }

    private func pullTextIfNeeded(_ peer: String, model: AppModel) {
        guard let offer = pending[peer], !offer.confirm, offer.textCount > 0 else { return }
        respond(offer, accept: true, textOnly: true, model: model)
    }

    func respond(_ offer: FileOffer, accept: Bool, textOnly: Bool = false, model: AppModel) {
        Task { @MainActor in
            if accept && !textOnly { await partialCleanup.value }
            guard pending[offer.peer]?.batch == offer.batch, receiving[offer.peer] == nil else { return }
            let request = ["peer": offer.peer, "batch": offer.batch]
            if accept {
                let id = UUID().uuidString.replacingOccurrences(of: "-", with: "").lowercased()
                var fields = request
                if !textOnly && offer.textCount < offer.count {
                    fields["dest"] = Self.downloads.path
                }
                fields["id"] = id
                let failure = model.tr("无法开始接收，请重试", "Couldn't start receiving. Try again.")
                guard post(bridge.pullFiles, fields, failure: failure, model: model) else { return }
                receiving[offer.peer] = (id, offer)
            } else {
                let failure = model.tr("无法拒绝这批内容，请重试", "Couldn't decline these items. Try again.")
                guard post(bridge.declineFiles, request, failure: failure, model: model) else { return }
            }
            pending[offer.peer] = nil
        }
    }

    func sendText(_ text: String, to peer: String, model: AppModel) -> Bool {
        guard model.devices.contains(where: { $0.id == peer && $0.isOnline }) else {
            model.showToast(model.tr("目标电脑未在线，请开机后再发", "Computer offline. Turn it on before sending."))
            return false
        }
        let id = UUID().uuidString.replacingOccurrences(of: "-", with: "").lowercased()
        let failure = model.tr("未能发送文字", "Couldn't send text.")
        guard post(bridge.sendText, ["peer": peer, "id": id, "text": text], failure: failure, model: model) else { return false }
        uploads[id] = []
        return true
    }

    func consume(_ item: ReceivedText, dismiss: Bool = false, model: AppModel) {
        guard let index = texts.firstIndex(where: { $0.id == item.id }) else { return }
        let request: [String: Any] = ["peer": item.peer, "id": item.job, "paths": [String](), "texts": [item.offer]]
        let failure = model.tr("未能确认收件", "Could not send receipt")
        if post(bridge.acceptFiles, request, failure: failure, model: model) || dismiss {
            texts.remove(at: index)
        } else {
            texts[index].receiptFailed = true
        }
    }

    func send(to peer: String, urls: [URL] = [], photos: [PhotosPickerItem] = [], model: AppModel) {
        Task { @MainActor in
            var copies: [PickedFile] = []
            do {
                for url in urls {
                    let copy = try await Task.detached { try PickedFile(copying: url) }.value
                    copies.append(copy)
                }
                for item in photos {
                    guard let copy = try await item.loadTransferable(type: PickedFile.self) else {
                        throw CocoaError(.fileReadUnknown)
                    }
                    copies.append(copy)
                }
                guard !copies.isEmpty else { return }
                let id = UUID().uuidString.replacingOccurrences(of: "-", with: "").lowercased()
                let failure = model.devices.first(where: { $0.id == peer })?.isOnline == false
                    ? model.tr("目标电脑未在线，请开机后再发", "Computer offline. Turn it on before sending.")
                    : model.tr("未能开始发送文件，请重试", "Couldn't start sending files. Try again.")
                if post(bridge.sendFiles, ["peer": peer, "id": id, "sources": copies.map { $0.url.path }],
                        failure: failure, model: model) {
                    uploads[id] = copies
                    model.showToast(model.tr("正在发送…", "Sending…"))
                    return
                }
            } catch { model.showToast(error.localizedDescription) }
            Task.detached { [copies] in copies.forEach { $0.discard() } }
        }
    }

    func update(_ json: String, model: AppModel) {
        guard let update = try? JSONDecoder().decode(Update.self, from: Data(json.utf8)) else { return }
        for job in update.jobs where job.state != "queued" && job.state != "running" {
            if let files = uploads.removeValue(forKey: job.id) {
                if !files.isEmpty { Task.detached { files.forEach { $0.discard() } } }
                switch job.state {
                case "completed": model.showToast(job.error ?? model.tr("已发送", "Sent"))
                case "canceled": model.showToast(model.tr("发送已取消", "Send canceled"))
                default: model.showToast(job.error ?? model.tr("发送失败", "Send failed"))
                }
            }
            guard receiving[update.peer]?.id == job.id else { continue }
            receiving[update.peer] = nil
            defer { pullTextIfNeeded(update.peer, model: model) }
            if let error = job.error { model.showToast(error) }
            if let items = job.texts {
                texts += items.map { ReceivedText(peer: update.peer, job: job.id, offer: $0.id, text: $0.text) }
            }
            guard let paths = job.paths, !paths.isEmpty else { continue }
            // Rust already published these in Documents. PhotoKit failure must not lose the files.
            let urls = paths.map { URL(fileURLWithPath: $0) }
            received = urls
            let failure = model.tr("文件已保存，但无法确认收件", "Files saved, but receipt couldn't be confirmed.")
            _ = post(bridge.acceptFiles, ["peer": update.peer, "id": job.id, "paths": paths], failure: failure, model: model)
            let previous = albumImport
            albumImport = Task { @MainActor in
                await previous?.value
                do { try await LocalMediaSaver.save(urls) }
                catch { model.showToast(model.tr("相册写入失败，已保存至文件 · RemoteControl",
                                                   "Photos unavailable. Saved in Files · RemoteControl.")) }
            }
        }
    }
}

struct FileInbox: View {
    let model: AppModel
    let offers: [FileOffer]
    @ObservedObject private var files = FileTransfers.shared
    @State private var preview: URL?

    var body: some View {
        VStack(alignment: .leading) {
            ForEach(files.texts) { item in
                let name = model.devices.first { $0.id == item.peer }?.displayName ?? String(item.peer.prefix(8))
                HStack {
                    Text(model.tr("\(name) 发来文字", "Text from \(name)")).font(.subheadline).lineLimit(1)
                    Spacer()
                    if item.receiptFailed {
                        Button(model.tr("重试回执", "Retry receipt")) { files.consume(item, model: model) }
                    }
                    Button { files.consume(item, dismiss: true, model: model) } label: { Image(systemName: "xmark") }
                        .accessibilityLabel(model.tr("关闭", "Dismiss"))
                }
                HStack {
                    Text(verbatim: item.text).font(.subheadline).lineLimit(2)
                    Spacer()
                    if let link = item.link {
                        Button(model.tr("打开链接", "Open link")) {
                            UIApplication.shared.open(link) { opened in
                                if opened { files.consume(item, model: model) }
                                else { model.showToast(model.tr("无法打开链接", "Couldn't open link")) }
                            }
                        }
                    }
                    Button(model.tr("复制", "Copy")) {
                        UIPasteboard.general.string = item.text
                        files.consume(item, model: model)
                    }
                }
            }
            ForEach(offers) { offer in
                let busy = files.receiving[offer.peer] != nil
                HStack {
                    Text(verbatim: offer.summary(model: model)).font(.subheadline).lineLimit(3)
                    Spacer()
                    if !busy && !offer.confirm {
                        Button(model.tr("拒绝", "Decline"), role: .destructive) {
                            files.respond(offer, accept: false, model: model)
                        }
                    }
                    Button(busy ? model.tr("接收中…", "Receiving…") : model.tr("接收", "Receive")) {
                        files.respond(offer, accept: true, model: model)
                    }
                    .buttonStyle(.borderedProminent)
                    .disabled(busy)
                }
            }
            if !files.received.isEmpty {
                HStack {
                    Text(model.tr("已收到 \(files.received.count) 项", "Received \(files.received.count) items"))
                    Spacer()
                    Menu(model.tr("打开", "Open")) {
                        ForEach(files.received, id: \.self) { url in
                            Button(url.lastPathComponent) { preview = url }
                        }
                    }
                    ShareLink(items: files.received) { Image(systemName: "square.and.arrow.up") }
                    Button { files.received = [] } label: { Image(systemName: "xmark") }
                }
            }
        }
        .quickLookPreview($preview)
    }
}

struct FileReceiveConsent: ViewModifier {
    @ObservedObject var model: AppModel
    @ObservedObject private var files = FileTransfers.shared
    @State private var dismissedBatch: String?

    func body(content: Content) -> some View {
        let offer = model.devices.lazy.filter(\.isOnline).compactMap { files.pending[$0.id] }.first {
            $0.confirm && files.receiving[$0.peer] == nil
        }
        let prompt = dismissedBatch == offer?.batch ? nil : offer
        content
            .safeAreaInset(edge: .top, spacing: 0) {
                if let offer, dismissedBatch == offer.batch {
                    Button(model.tr("重新确认收件", "Review incoming transfer")) { dismissedBatch = nil }
                        .buttonStyle(.borderedProminent)
                }
            }
            .alert(item: Binding(get: { prompt }, set: { value in
                if value == nil { dismissedBatch = offer?.batch }
            })) { offer in
                Alert(title: Text(offer.textCount > 0 ? model.tr("接收文字？", "Receive text?") : model.tr("接收文件？", "Receive files?")),
                      message: Text(verbatim: offer.summary(model: model)),
                      primaryButton: .default(Text(model.tr("接收", "Receive"))) { files.respond(offer, accept: true, model: model) },
                      secondaryButton: .cancel(Text(model.tr("拒绝", "Decline"))) { files.respond(offer, accept: false, model: model) })
            }
            .task(id: prompt?.batch) {
                guard let offer = prompt else { return }
                do { try await Task.sleep(nanoseconds: 30_000_000_000) }
                catch { return }
                files.respond(offer, accept: false, model: model)
            }
    }
}
