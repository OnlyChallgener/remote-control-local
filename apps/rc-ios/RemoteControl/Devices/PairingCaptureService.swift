import AVFoundation

/// Owns capture commands and the metadata delegate on one serial queue. A shared queue also
/// orders an old attempt's stop ahead of a replacement attempt's start during a quick reopen.
final class PairingCaptureService: NSObject, AVCaptureMetadataOutputObjectsDelegate {
    enum Event {
        case ready(AVCaptureDevice)
        case interrupted
        case torch(available: Bool, active: Bool)
        case scan(PairingScanGate.Result)
        case failed
    }

    let session = AVCaptureSession()
    private static let queue = DispatchQueue(label: "com.rc.ios.pairing-camera", qos: .userInitiated)
    private let onEvent: @MainActor (Event) -> Void
    // Cancellation must take effect even while startRunning is blocking the session queue.
    private let cancellation = DispatchWorkItem(block: {})
    private var device: AVCaptureDevice?
    private var output: AVCaptureMetadataOutput?
    private var region: CGRect?
    private var observers: [NSObjectProtocol] = []
    private var torchObservation: [NSKeyValueObservation] = []
    private var gate = PairingScanGate()
    private var ended = false
    private var resetting = false

    init(onEvent: @escaping @MainActor (Event) -> Void) { self.onEvent = onEvent }

    func start() {
        Self.queue.async { [self] in
            guard !cancellation.isCancelled else { return }
            guard configure() else { fail(); return }
            guard !cancellation.isCancelled else { end(); return }
            observeCamera()
            startOrResume()
        }
    }

    func stop() {
        cancellation.cancel()
        Self.queue.async { [self] in end() }
    }

    func setRegion(_ rect: CGRect?) {
        Self.queue.async { [self] in
            guard !ended, !cancellation.isCancelled, region != rect else { return }
            region = rect
            if let rect { output?.rectOfInterest = rect }
        }
    }

    func toggleTorch() {
        Self.queue.async { [self] in
            guard let device, !ended, !cancellation.isCancelled, session.isRunning, !session.isInterrupted else { return }
            setTorch(device.torchMode != .on)
            publishTorch()
        }
    }

    private func configure() -> Bool {
        guard AVCaptureDevice.authorizationStatus(for: .video) == .authorized,
              let camera = AVCaptureDevice.default(.builtInWideAngleCamera, for: .video, position: .back),
              let input = try? AVCaptureDeviceInput(device: camera), session.canAddInput(input) else { return false }

        session.beginConfiguration()
        defer { session.commitConfiguration() }
        session.addInput(input)
        if session.canSetSessionPreset(.hd1920x1080) { session.sessionPreset = .hd1920x1080 }
        if session.isMultitaskingCameraAccessSupported { session.isMultitaskingCameraAccessEnabled = true }

        let metadata = AVCaptureMetadataOutput()
        guard session.canAddOutput(metadata) else { return false }
        session.addOutput(metadata)
        guard metadata.availableMetadataObjectTypes.contains(.qr) else { return false }
        metadata.setMetadataObjectsDelegate(self, queue: Self.queue)
        metadata.metadataObjectTypes = [.qr]
        output = metadata
        device = camera

        if (try? camera.lockForConfiguration()) != nil {
            defer { camera.unlockForConfiguration() }
            if camera.isFocusModeSupported(.continuousAutoFocus) { camera.focusMode = .continuousAutoFocus }
            if camera.isExposureModeSupported(.continuousAutoExposure) { camera.exposureMode = .continuousAutoExposure }
        }
        return true
    }

    private func observeCamera() {
        let center = NotificationCenter.default
        for name in [AVCaptureSession.wasInterruptedNotification, AVCaptureSession.interruptionEndedNotification,
                     AVCaptureSession.runtimeErrorNotification] {
            let observer = center.addObserver(forName: name, object: session, queue: nil) { [weak self] note in
                let code = (note.userInfo?[AVCaptureSessionErrorKey] as? AVError)?.code
                Self.queue.async { [weak self] in self?.sessionChanged(name, error: code) }
            }
            observers.append(observer)
        }
        guard let device, device.hasTorch else { return }
        torchObservation = [
            device.observe(\.isTorchAvailable) { [weak self] _, _ in self?.torchChanged() },
            device.observe(\.isTorchActive) { [weak self] _, _ in self?.torchChanged() },
        ]
    }

    private func sessionChanged(_ name: Notification.Name, error: AVError.Code?) {
        guard !ended, !cancellation.isCancelled else { return }
        switch name {
        case AVCaptureSession.wasInterruptedNotification:
            // The interruption may already have ended before this block got the session queue.
            if session.isInterrupted { suspend() }
        case AVCaptureSession.interruptionEndedNotification:
            startOrResume()
        case AVCaptureSession.runtimeErrorNotification:
            guard error == .mediaServicesWereReset, !resetting else { fail(); return }
            resetting = true
            startOrResume()
        default:
            break
        }
    }

    private func startOrResume() {
        guard !ended, !cancellation.isCancelled, let device else { return }
        if session.isInterrupted { suspend(); return }
        if !session.isRunning { session.startRunning() }
        guard !cancellation.isCancelled else { end(); return }
        if session.isInterrupted { suspend(); return }
        guard session.isRunning else { fail(); return }
        resetting = false
        gate.resume()
        publish(.ready(device))
        publishTorch()
    }

    private func suspend() {
        gate.pause()
        setTorch(false)
        publish(.interrupted)
        publishTorch()
    }

    private func setTorch(_ enabled: Bool) {
        guard let device, device.hasTorch, !enabled || device.isTorchAvailable else { return }
        let mode: AVCaptureDevice.TorchMode = enabled ? .on : .off
        guard device.torchMode != mode, device.isTorchModeSupported(mode),
              (try? device.lockForConfiguration()) != nil else { return }
        defer { device.unlockForConfiguration() }
        device.torchMode = mode
    }

    private func torchChanged() {
        Self.queue.async { [weak self] in self?.publishTorch() }
    }

    private func publishTorch() {
        guard !ended, !cancellation.isCancelled, let device else { return }
        if device.hasTorch, !device.isTorchAvailable { setTorch(false) }
        publish(.torch(available: device.hasTorch && device.isTorchAvailable && session.isRunning && !session.isInterrupted,
                       active: device.isTorchActive))
    }

    private func publish(_ event: Event) {
        DispatchQueue.main.async { [self] in
            guard !cancellation.isCancelled else { return }
            onEvent(event)
        }
    }

    private func fail() {
        end()
        publish(.failed)
    }

    private func end() {
        guard !ended else { return }
        ended = true
        gate.finish()
        torchObservation.removeAll()
        for observer in observers { NotificationCenter.default.removeObserver(observer) }
        observers.removeAll()
        setTorch(false)
        output?.setMetadataObjectsDelegate(nil, queue: nil)
        if session.isRunning || session.isInterrupted { session.stopRunning() }
    }

    func metadataOutput(_ output: AVCaptureMetadataOutput, didOutput objects: [AVMetadataObject], from connection: AVCaptureConnection) {
        guard !ended, !cancellation.isCancelled, region != nil, session.isRunning, !session.isInterrupted else { return }
        let payloads = objects.compactMap { ($0 as? AVMetadataMachineReadableCodeObject)?.stringValue }
        guard let result = gate.ingest(payloads) else { return }
        if case .code = result {
            // Return from the delegate before stopping the underlying capture pipeline.
            Self.queue.async { [self] in end() }
        }
        publish(.scan(result))
    }
}
