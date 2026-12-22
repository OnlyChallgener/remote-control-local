import AVFoundation
import AVKit
import CoreMedia

/// Owns one explicitly user-started AVKit PiP session for the live sample-buffer stream.
/// All methods and callbacks are expected on the main queue.
final class PictureInPictureCoordinator: NSObject {
    var onPhaseChange: (PictureInPicturePhase) -> Void = { _ in }
    var onFailure: (String?) -> Void = { _ in }
    var canRestore: () -> Bool = { false }

    private(set) var phase: PictureInPicturePhase = .idle {
        didSet { onPhaseChange(phase) }
    }
    private var controller: AVPictureInPictureController?
    private var possibleObservation: NSKeyValueObservation?
    private var timeout: DispatchWorkItem?
    private var startIssued = false
    private weak var boundLayer: AVSampleBufferDisplayLayer?

    var isSupported: Bool { AVPictureInPictureController.isPictureInPictureSupported() }
    var isStarting: Bool { phase == .starting }
    var isActive: Bool { phase == .active || phase == .stopping }

    func start(with layer: AVSampleBufferDisplayLayer, prepareAudio: (@escaping (Bool) -> Void) -> Void) {
        guard isSupported, phase == .idle else { return }

        let source = AVPictureInPictureController.ContentSource(
            sampleBufferDisplayLayer: layer,
            playbackDelegate: self
        )
        let pip = AVPictureInPictureController(contentSource: source)
        pip.delegate = self
        pip.canStartPictureInPictureAutomaticallyFromInline = false
        pip.requiresLinearPlayback = true
        controller = pip
        boundLayer = layer
        phase = .starting

        let work = DispatchWorkItem { [weak self, weak pip] in
            guard let self, let pip, self.controller === pip, self.phase == .starting else { return }
            self.cancel()
            self.onFailure(nil)
        }
        timeout = work
        DispatchQueue.main.asyncAfter(deadline: .now() + 6, execute: work)

        prepareAudio { [weak self, weak pip] ready in
            guard let self, let pip, self.controller === pip, self.phase == .starting else { return }
            guard ready else { self.cancel(); self.onFailure(nil); return }
            // AVKit can report false briefly while preparing a sample-buffer content source.
            self.possibleObservation = pip.observe(\.isPictureInPicturePossible, options: [.initial, .new]) { [weak self] pip, _ in
                DispatchQueue.main.async { [weak self] in
                    guard let self, self.controller === pip, self.phase == .starting,
                          !self.startIssued, pip.isPictureInPicturePossible else { return }
                    self.startIssued = true
                    pip.startPictureInPicture()
                }
            }
        }
    }

    func stop() {
        guard let pip = controller, phase != .idle else { return }
        if phase == .starting {
            cancel()
        } else {
            pip.stopPictureInPicture()
        }
    }

    /// A renderer replacement cannot safely keep the old content source. Stop PiP before AVKit
    /// can display frames from a stale layer, then require another explicit user start.
    func rendererWasReplaced(_ newLayer: AVSampleBufferDisplayLayer) {
        guard boundLayer !== newLayer else { return }
        if phase != .idle { cancel() }
    }

    /// Used for session teardown and renderer loss. It intentionally does not pretend PiP stopped
    /// asynchronously; the content source is invalid immediately and a late callback is ignored.
    func cancel() {
        guard let pip = controller else { return }
        pip.delegate = nil
        pip.contentSource = nil
        pip.stopPictureInPicture()
        finish()
    }

    private func finish() {
        timeout?.cancel()
        timeout = nil
        possibleObservation = nil
        startIssued = false
        boundLayer = nil
        controller = nil
        phase = .idle
    }
}

extension PictureInPictureCoordinator: AVPictureInPictureControllerDelegate {
    func pictureInPictureControllerDidStartPictureInPicture(_ pip: AVPictureInPictureController) {
        guard controller === pip, phase == .starting else { return }
        timeout?.cancel()
        timeout = nil
        possibleObservation = nil
        phase = .active
    }

    func pictureInPictureControllerWillStopPictureInPicture(_ pip: AVPictureInPictureController) {
        if controller === pip { phase = .stopping }
    }

    func pictureInPictureControllerDidStopPictureInPicture(_ pip: AVPictureInPictureController) {
        if controller === pip { finish() }
    }

    func pictureInPictureController(_ pip: AVPictureInPictureController,
                                    failedToStartPictureInPictureWithError error: Error) {
        guard controller === pip else { return }
        finish()
        onFailure(error.localizedDescription)
    }

    func pictureInPictureController(_ pip: AVPictureInPictureController,
                                    restoreUserInterfaceForPictureInPictureStopWithCompletionHandler completionHandler: @escaping (Bool) -> Void) {
        completionHandler(controller === pip && canRestore())
    }
}

extension PictureInPictureCoordinator: AVPictureInPictureSampleBufferPlaybackDelegate {
    func pictureInPictureControllerTimeRangeForPlayback(_ pip: AVPictureInPictureController) -> CMTimeRange {
        CMTimeRange(start: .zero, duration: .positiveInfinity)
    }

    func pictureInPictureControllerIsPlaybackPaused(_ pip: AVPictureInPictureController) -> Bool { false }

    func pictureInPictureController(_ pip: AVPictureInPictureController, setPlaying playing: Bool) {
        // A remote desktop has no recorded timeline. Stopping on pause avoids a misleading
        // frozen PiP window while preserving the user's audio setting.
        if !playing, controller === pip, phase == .active { stop() }
    }

    func pictureInPictureController(_ pip: AVPictureInPictureController,
                                    didTransitionToRenderSize newRenderSize: CMVideoDimensions) {}

    func pictureInPictureController(_ pip: AVPictureInPictureController,
                                    skipByInterval interval: CMTime,
                                    completion completionHandler: @escaping @Sendable () -> Void) {
        completionHandler()
    }

    func pictureInPictureControllerShouldProhibitBackgroundAudioPlayback(_ pip: AVPictureInPictureController) -> Bool {
        false
    }
}
