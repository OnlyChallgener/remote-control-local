import Foundation
import UIKit
import UniformTypeIdentifiers

/// UIKit adapter around `UIPasteboard.general` for bidirectional clipboard sync.
/// All metadata queries (`changeCount`, `hasStrings`, `hasImages`) avoid triggering the iOS 16+
/// paste permission sheet; content reads happen only when explicitly requested or when
/// `ClipboardSyncEngine.shouldAutoReadLocal(...)` approves.
final class ClipboardBridge {
    var onPasteboardChanged: () -> Void = {}

    private var observer: NSObjectProtocol?

    init() {
        observer = NotificationCenter.default.addObserver(
            forName: UIPasteboard.changedNotification,
            object: UIPasteboard.general,
            queue: .main
        ) { [weak self] _ in
            self?.onPasteboardChanged()
        }
    }

    deinit {
        if let observer {
            NotificationCenter.default.removeObserver(observer)
        }
    }

    var changeCount: Int { UIPasteboard.general.changeCount }
    var hasStrings: Bool { UIPasteboard.general.hasStrings }
    var hasImages: Bool { UIPasteboard.general.hasImages }

    /// Reads the current local pasteboard payload, preferring text over image when both are
    /// present (matching Windows `clipboard.rs` so rich-text copies don't send unwanted bitmaps).
    func readPayload() -> ClipboardPayload? {
        let pb = UIPasteboard.general
        if pb.hasStrings, let text = pb.string, !text.isEmpty {
            let payload = ClipboardPayload.text(text)
            if payload.isValidForWire {
                return payload
            }
        }
        if pb.hasImages {
            if let rawPng = pb.data(forPasteboardType: UTType.png.identifier),
               ClipboardPayload.isValidPngData(rawPng),
               rawPng.count <= ClipboardSyncLimits.maxTransferBytes {
                return .png(rawPng)
            }
            if let image = pb.image, let png = Self.encodeImageToPng(image) {
                return .png(png)
            }
        }
        return nil
    }

    /// Writes a remote payload into `UIPasteboard.general` and returns the resulting `changeCount`.
    func writePayload(_ payload: ClipboardPayload) -> Int {
        let pb = UIPasteboard.general
        switch payload {
        case .text(let text):
            pb.string = text
        case .png(let data):
            pb.setData(data, forPasteboardType: UTType.png.identifier)
        }
        return pb.changeCount
    }

    /// Normalizes arbitrary image bytes (PNG, JPEG, HEIC, TIFF) into a wire-safe PNG payload.
    nonisolated static func normalizeImageDataToPng(_ data: Data) -> Data? {
        guard !data.isEmpty else { return nil }
        if ClipboardPayload.isValidPngData(data), data.count <= ClipboardSyncLimits.maxTransferBytes {
            return data
        }
        guard let image = UIImage(data: data) else { return nil }
        return encodeImageToPng(image)
    }

    /// Encodes a `UIImage` to PNG while capping total pixels at `ClipboardSyncLimits.maxImagePixels`.
    nonisolated static func encodeImageToPng(_ image: UIImage) -> Data? {
        let pixelW = image.size.width * image.scale
        let pixelH = image.size.height * image.scale
        guard pixelW > 0, pixelH > 0 else { return nil }

        let targetImage: UIImage
        let totalPixels = pixelW * pixelH
        if totalPixels > Double(ClipboardSyncLimits.maxImagePixels) {
            let factor = sqrt(Double(ClipboardSyncLimits.maxImagePixels) / totalPixels)
            let newSize = CGSize(width: max(1, floor(pixelW * factor)), height: max(1, floor(pixelH * factor)))
            let format = UIGraphicsImageRendererFormat()
            format.scale = 1
            format.opaque = false
            targetImage = UIGraphicsImageRenderer(size: newSize, format: format).image { _ in
                image.draw(in: CGRect(origin: .zero, size: newSize))
            }
        } else {
            targetImage = image
        }

        guard let png = targetImage.pngData(),
              ClipboardPayload.isValidPngData(png),
              png.count <= ClipboardSyncLimits.maxTransferBytes else {
            return nil
        }
        return png
    }
}
