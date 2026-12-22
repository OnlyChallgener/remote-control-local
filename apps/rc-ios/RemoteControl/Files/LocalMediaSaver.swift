import CoreTransferable
import Photos
import UniformTypeIdentifiers

/// Picker URLs may be revoked before a queued upload starts. Own only this temporary copy.
struct PickedFile: Transferable {
    let url: URL

    static var transferRepresentation: some TransferRepresentation {
        FileRepresentation(importedContentType: .image) { try PickedFile(copying: $0.file) }
        FileRepresentation(importedContentType: .movie) { try PickedFile(copying: $0.file) }
    }

    init(copying source: URL) throws {
        let access = source.startAccessingSecurityScopedResource()
        defer { if access { source.stopAccessingSecurityScopedResource() } }
        let fm = FileManager.default
        let directory = fm.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try fm.createDirectory(at: directory, withIntermediateDirectories: false)
        let target = directory.appendingPathComponent(source.lastPathComponent)
        url = target
        do {
            // File providers (including iCloud) may need to materialize a security-scoped URL.
            if access {
                var coordinationError: NSError?
                var copy: Result<Void, Error>?
                NSFileCoordinator(filePresenter: nil).coordinate(readingItemAt: source, options: [], error: &coordinationError) { readable in
                    copy = Result { try fm.copyItem(at: readable, to: target) }
                }
                if let coordinationError { throw coordinationError }
                guard let copy else { throw CocoaError(.fileReadUnknown) }
                try copy.get()
            } else {
                try fm.copyItem(at: source, to: target)
            }
        } catch {
            try? fm.removeItem(at: directory)
            throw error
        }
    }

    func discard() { try? FileManager.default.removeItem(at: url.deletingLastPathComponent()) }
}

enum LocalMediaSaver {
    static func mediaType(_ name: String) -> PHAssetResourceType? {
        guard let type = UTType(filenameExtension: (name as NSString).pathExtension) else { return nil }
        if type.conforms(to: .image) { return .photo }
        if type.conforms(to: .movie) { return .video }
        return nil
    }

    static func save(_ files: [URL]) async throws {
        let resources = files.compactMap { url in mediaType(url.lastPathComponent).map { (url, $0) } }
        guard !resources.isEmpty else { return }
        let access = await PHPhotoLibrary.requestAuthorization(for: .addOnly)
        guard access == .authorized || access == .limited else { throw CocoaError(.fileWriteNoPermission) }
        try await PHPhotoLibrary.shared().performChanges {
            for (url, type) in resources {
                PHAssetCreationRequest.forAsset().addResource(with: type, fileURL: url, options: nil)
            }
        }
    }
}
