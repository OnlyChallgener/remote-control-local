import AVFoundation
import UIKit

/// The guide and the metadata crop use the same preview-layer rectangle, including after resizing.
final class PairingCameraPreview: UIView {
    override class var layerClass: AnyClass { AVCaptureVideoPreviewLayer.self }
    var previewLayer: AVCaptureVideoPreviewLayer { layer as! AVCaptureVideoPreviewLayer }
    var onRegion: ((CGRect?) -> Void)?
    private let shade = CAShapeLayer()
    private let guide = CAShapeLayer()
    private var isReady = false
    private var lastRegion: CGRect?
    private var rotationObservation: NSKeyValueObservation?
    @available(iOS 17.0, *) private var rotation: AVCaptureDevice.RotationCoordinator? {
        get { rotationStorage as? AVCaptureDevice.RotationCoordinator }
        set { rotationStorage = newValue }
    }
    private var rotationStorage: AnyObject?

    init() {
        super.init(frame: .zero)
        backgroundColor = .black
        clipsToBounds = true
        previewLayer.videoGravity = .resizeAspectFill
        shade.fillColor = UIColor.black.withAlphaComponent(0.42).cgColor
        shade.fillRule = .evenOdd
        guide.fillColor = UIColor.clear.cgColor
        guide.strokeColor = UIColor.white.cgColor
        guide.lineWidth = 2
        layer.addSublayer(shade)
        layer.addSublayer(guide)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("Use init()") }

    override func layoutSubviews() {
        super.layoutSubviews()
        updateGuideAndRegion()
    }

    override func didMoveToWindow() {
        super.didMoveToWindow()
        updateGuideAndRegion()
    }

    func ready(with device: AVCaptureDevice) {
        isReady = true
        if #available(iOS 17.0, *), rotation == nil {
            let coordinator = AVCaptureDevice.RotationCoordinator(device: device, previewLayer: previewLayer)
            rotation = coordinator
            rotationObservation = coordinator.observe(\.videoRotationAngleForHorizonLevelPreview) { [weak self] _, _ in
                // RotationCoordinator delivers these KVO callbacks on the main queue.
                MainActor.assumeIsolated { self?.updateGuideAndRegion() }
            }
        }
        updateGuideAndRegion()
    }

    private func updateGuideAndRegion() {
        let bounds = previewLayer.bounds
        let frame = PairingScanGeometry.guide(in: CGRect(origin: .zero, size: bounds.size))
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        shade.frame = bounds
        guide.frame = bounds
        let path = UIBezierPath(roundedRect: frame, cornerRadius: min(18, frame.width / 4))
        let dim = UIBezierPath(rect: shade.bounds)
        dim.append(path)
        shade.path = dim.cgPath
        guide.path = path.cgPath
        CATransaction.commit()

        var region: CGRect?
        if isReady, window != nil, !frame.isEmpty, let connection = previewLayer.connection {
            if #available(iOS 17.0, *) {
                if let angle = rotation?.videoRotationAngleForHorizonLevelPreview,
                   connection.videoRotationAngle != angle, connection.isVideoRotationAngleSupported(angle) {
                    connection.videoRotationAngle = angle
                }
            } else if let orientation = window?.windowScene?.interfaceOrientation,
                      let direction = AVCaptureVideoOrientation(rawValue: orientation.rawValue),
                      connection.isVideoOrientationSupported, connection.videoOrientation != direction {
                connection.videoOrientation = direction
            }
            let layerRect = frame.offsetBy(dx: bounds.minX, dy: bounds.minY)
            region = PairingScanGeometry.normalizedRegion(previewLayer.metadataOutputRectConverted(fromLayerRect: layerRect))
        }
        if region != lastRegion {
            lastRegion = region
            onRegion?(region)
        }
    }
}
