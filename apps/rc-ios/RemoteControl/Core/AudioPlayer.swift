import AVFoundation
import Foundation
import OSLog

/// Plays interleaved PCM16 from the engine's audio worker without building up speaker latency.
final class AudioPlayer {
    var onMediaServicesReset: (() -> Void)?

    private let queue = DispatchQueue(label: "rc.audio", qos: .userInteractive)
    private var engine = AVAudioEngine()
    private var player = AVAudioPlayerNode()
    private let log = Logger(subsystem: "com.rc.ios", category: "audio")
    private var observers: [NSObjectProtocol] = []
    private var engineConfigObserver: NSObjectProtocol?

    // Called from the native callback, the audio queue, and the session lifecycle.
    private let admissionLock = NSLock()
    private var acceptingPackets = false
    private var activeSessionToken: UInt64 = 0
    private var generation: UInt64 = 0
    private var budget = AudioQueueBudget()

    // Audio queue only.
    private var activeSession = false
    private var pipOwnsSession = false
    private var interrupted = false
    private var mediaServicesResetPending = false
    private var format: AVAudioFormat?
    private var reportedRate = 0
    private var didLogStartFailure = false

    init() {
        engine.attach(player)
        observeEngineConfigurationChange()
        let center = NotificationCenter.default
        observers.append(center.addObserver(forName: AVAudioSession.routeChangeNotification, object: nil, queue: nil) {
            [weak self] _ in
            self?.queue.async { [weak self] in self?.reportDeviceRate() }
        })
        observers.append(center.addObserver(forName: AVAudioSession.interruptionNotification, object: nil, queue: nil) {
            [weak self] notification in
            guard let raw = notification.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt,
                  let type = AVAudioSession.InterruptionType(rawValue: raw) else { return }
            self?.queue.async { [weak self] in self?.handleInterruption(type) }
        })
        observers.append(center.addObserver(forName: AVAudioSession.mediaServicesWereResetNotification, object: nil, queue: nil) {
            [weak self] _ in
            self?.queue.async { [weak self] in self?.handleMediaServicesReset() }
        })
    }

    deinit {
        observers.forEach { NotificationCenter.default.removeObserver($0) }
        if let engineConfigObserver {
            NotificationCenter.default.removeObserver(engineConfigObserver)
        }
    }

    private func observeEngineConfigurationChange() {
        if let engineConfigObserver {
            NotificationCenter.default.removeObserver(engineConfigObserver)
        }
        let targetEngine = engine
        engineConfigObserver = NotificationCenter.default.addObserver(
            forName: .AVAudioEngineConfigurationChange, object: targetEngine, queue: nil
        ) { [weak self] notification in
            guard let self else { return }
            self.queue.async { [weak self] in
                guard let self, notification.object as AnyObject? === self.engine else { return }
                self.resetForConfigurationChange()
            }
        }
    }

    func reset(sessionToken: UInt64) {
        admissionLock.lock()
        activeSessionToken = sessionToken
        generation &+= 1
        let epoch = generation
        budget = AudioQueueBudget()
        admissionLock.unlock()
        queue.async {
            guard self.currentEpoch() == epoch else { return }
            self.player.stop()
        }
    }

    /// PiP needs a playback-category session even with remote sound disabled. This does not
    /// admit PCM packets, start the engine or generate audio to keep the app running.
    func preparePictureInPicture(completion: @escaping (Bool) -> Void) {
        queue.async {
            self.pipOwnsSession = true
            // A new user-initiated PiP request can reactivate the replacement audio session,
            // even when remote PCM playback remains disabled after a media-services reset.
            self.mediaServicesResetPending = false
            self.activateSessionIfNeeded()
            let ready = self.activeSession
            DispatchQueue.main.async { completion(ready) }
        }
    }

    func endPictureInPicture() {
        queue.async {
            self.pipOwnsSession = false
            if !self.wantsPlayback { self.stopOnQueue() }
        }
    }

    /// Starts playback (idempotent). The first packet, not a full preroll, starts the node.
    func start() {
        admissionLock.lock()
        let wasAccepting = acceptingPackets
        acceptingPackets = true
        admissionLock.unlock()
        queue.async {
            // An explicit start clears the media-services reset gate so the new engine can activate.
            self.mediaServicesResetPending = false
            if !wasAccepting || (!self.activeSession && self.interrupted) {
                self.activateSessionIfNeeded(allowInterruptionRecovery: true)
            }
        }
    }

    /// Retries activation when returning to the foreground if iOS never delivered an `.ended` notice.
    func retryPlaybackIfNeeded() {
        guard wantsPlayback else { return }
        queue.async {
            guard !self.activeSession, !self.mediaServicesResetPending else { return }
            self.activateSessionIfNeeded(allowInterruptionRecovery: true)
        }
    }

    /// Stops playback and drops queued audio (idempotent).
    func stop() {
        admissionLock.lock()
        defer { admissionLock.unlock() }
        guard acceptingPackets else { return }
        acceptingPackets = false
        generation &+= 1
        budget = AudioQueueBudget()
        queue.async { self.stopOnQueue() }
    }

    /// Reserve before copying or posting work to the audio queue. Otherwise a blocked output
    /// could leave an unbounded backlog of copied samples outside the player node.
    func enqueue(sampleRate: UInt32, channels: UInt8, samples: UnsafeBufferPointer<Int16>, sessionToken: UInt64 = 0) {
        let ch = Int(channels)
        guard (1...2).contains(ch), sampleRate > 0, samples.count >= ch,
              samples.count.isMultiple(of: ch) else { return }
        let frames = samples.count / ch
        let durationMs = Double(frames) * 1_000 / Double(sampleRate)
        admissionLock.lock()
        guard acceptingPackets, sessionToken == activeSessionToken, budget.admit(durationMs) else {
            admissionLock.unlock()
            return
        }
        let epoch = generation
        admissionLock.unlock()

        let copy = Array(samples)
        queue.async {
            self.schedule(sampleRate: Double(sampleRate), channels: ch, samples: copy, durationMs: durationMs, epoch: epoch)
        }
    }

    private func activateSessionIfNeeded(allowInterruptionRecovery: Bool = false) {
        guard !activeSession, !mediaServicesResetPending, wantsPlayback || pipOwnsSession else { return }
        guard !interrupted || allowInterruptionRecovery else { return }
        let session = AVAudioSession.sharedInstance()
        do {
            // Remote sound should not stop the user's other audio. Prefer a short I/O cycle;
            // Bluetooth and USB routes may choose a different hardware buffer duration.
            try session.setCategory(.playback, mode: .default, options: [.mixWithOthers])
            try? session.setPreferredIOBufferDuration(0.01)
            try session.setActive(true)
            interrupted = false
            activeSession = true
            reportDeviceRate()
        } catch {
            logStartFailure(error)
        }
    }

    private func reportDeviceRate() {
        guard activeSession, !interrupted, wantsPlayback || pipOwnsSession else { return }
        let rate = AVAudioSession.sharedInstance().sampleRate
        guard rate.isFinite, rate > 0, rate <= Double(Int32.max) else { return }
        let hz = Int(rate.rounded())
        guard hz != reportedRate else { return }
        reportedRate = hz
        RcBridge.shared.setAudioDeviceRate(hz)
    }

    private func stopOnQueue() {
        player.stop()
        engine.stop()
        guard !pipOwnsSession else { return }
        let wasActive = activeSession
        activeSession = false
        reportedRate = 0
        didLogStartFailure = false
        if wasActive {
            try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
        }
    }

    private func resetForConfigurationChange() {
        // The engine has already stopped on a hardware format change. Do not wait for any
        // old completion callbacks: their packets do not belong to the new graph.
        guard !engine.isRunning else { return }
        invalidatePackets()
        player.stop()
        format = nil
        reportDeviceRate()
    }

    private func handleInterruption(_ type: AVAudioSession.InterruptionType) {
        switch type {
        case .began:
            interrupted = true
            activeSession = false
            invalidatePackets()
            player.stop()
            engine.stop()
        case .ended:
            interrupted = false
            activateSessionIfNeeded()
        @unknown default:
            break
        }
    }

    /// Apple invalidates existing audio objects on media services reset; build a fresh graph
    /// and pause playback until an explicit user action re-enables sound.
    private func handleMediaServicesReset() {
        admissionLock.lock()
        acceptingPackets = false
        generation &+= 1
        budget = AudioQueueBudget()
        admissionLock.unlock()

        mediaServicesResetPending = true
        activeSession = false
        interrupted = false
        format = nil
        reportedRate = 0
        didLogStartFailure = false

        engine.stop()
        player = AVAudioPlayerNode()
        engine = AVAudioEngine()
        engine.attach(player)
        observeEngineConfigurationChange()

        if let notify = onMediaServicesReset {
            DispatchQueue.main.async(execute: notify)
        }
    }

    private var wantsPlayback: Bool {
        admissionLock.lock()
        defer { admissionLock.unlock() }
        return acceptingPackets
    }

    private func currentEpoch() -> UInt64 {
        admissionLock.lock()
        defer { admissionLock.unlock() }
        return generation
    }

    private func invalidatePackets() {
        admissionLock.lock()
        defer { admissionLock.unlock() }
        generation &+= 1
        budget = AudioQueueBudget()
    }

    private func isCurrent(_ epoch: UInt64) -> Bool {
        admissionLock.lock()
        defer { admissionLock.unlock() }
        return acceptingPackets && generation == epoch
    }

    private func finish(_ durationMs: Double, epoch: UInt64) {
        admissionLock.lock()
        defer { admissionLock.unlock() }
        // stop()/configuration changes can complete old callbacks after a restart.
        if generation == epoch { budget.release(durationMs) }
    }

    private func logStartFailure(_ error: Error) {
        guard !didLogStartFailure else { return }
        didLogStartFailure = true
        log.error("Remote audio could not start: \(error.localizedDescription, privacy: .public)")
    }

    private func schedule(sampleRate: Double, channels: Int, samples: [Int16], durationMs: Double, epoch: UInt64) {
        var scheduled = false
        defer { if !scheduled { finish(durationMs, epoch: epoch) } }
        guard isCurrent(epoch), !interrupted else { return }
        activateSessionIfNeeded()
        guard activeSession else { return }
        if format?.sampleRate != sampleRate || format.map({ Int($0.channelCount) }) != channels {
            guard let f = AVAudioFormat(standardFormatWithSampleRate: sampleRate, channels: AVAudioChannelCount(channels)) else { return }
            player.stop()
            engine.stop()
            engine.disconnectNodeOutput(player)
            engine.connect(player, to: engine.mainMixerNode, format: f)
            format = f
        }
        guard let format else { return }
        if !engine.isRunning {
            do {
                try engine.start()
            } catch {
                logStartFailure(error)
                return
            }
        }
        didLogStartFailure = false

        let frames = samples.count / channels
        guard let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: AVAudioFrameCount(frames)),
              let planes = buffer.floatChannelData else { return }
        buffer.frameLength = AVAudioFrameCount(frames)
        let scale: Float = 1.0 / 32768.0
        for c in 0..<channels {
            let out = planes[c]
            var i = c
            for f in 0..<frames {
                out[f] = Float(samples[i]) * scale
                i += channels
            }
        }
        guard isCurrent(epoch) else { return }
        scheduled = true
        // `dataConsumed` may be reported before audio is rendered. On a route with its own
        // latency (e.g. Bluetooth), use rendered frames, not the hardware's speaker latency.
        player.scheduleBuffer(buffer, at: nil, options: [], completionCallbackType: .dataRendered) { [weak self] _ in
            self?.finish(durationMs, epoch: epoch)
        }
        if !player.isPlaying { player.play() }
    }
}
