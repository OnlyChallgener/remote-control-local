import SwiftUI

struct PairingCamera: UIViewRepresentable {
    let torchCommand: Int
    let onEvent: (PairingCaptureService.Event) -> Void

    @MainActor
    final class Coordinator {
        private var capture: PairingCaptureService?
        private var torchCommand: Int
        private var onEvent: ((PairingCaptureService.Event) -> Void)?

        init(_ camera: PairingCamera) {
            torchCommand = camera.torchCommand
            onEvent = camera.onEvent
        }

        func attach(_ view: PairingCameraPreview) {
            let capture = PairingCaptureService { [weak self, weak view] event in
                if case .ready(let device) = event { view?.ready(with: device) }
                self?.onEvent?(event)
            }
            self.capture = capture
            view.previewLayer.session = capture.session
            view.onRegion = { [weak capture] in capture?.setRegion($0) }
            capture.start()
        }

        func update(_ camera: PairingCamera) {
            onEvent = camera.onEvent
            guard torchCommand != camera.torchCommand else { return }
            torchCommand = camera.torchCommand
            capture?.toggleTorch()
        }

        func stop() {
            onEvent = nil
            capture?.stop()
            capture = nil
        }
    }

    func makeCoordinator() -> Coordinator { Coordinator(self) }

    func makeUIView(context: Context) -> PairingCameraPreview {
        let view = PairingCameraPreview()
        context.coordinator.attach(view)
        return view
    }

    func updateUIView(_ uiView: PairingCameraPreview, context: Context) { context.coordinator.update(self) }

    static func dismantleUIView(_ uiView: PairingCameraPreview, coordinator: Coordinator) {
        uiView.onRegion = nil
        coordinator.stop()
    }
}
