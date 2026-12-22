/// A capture attempt reports at most one successful scan and one unrelated-code hint.
struct PairingScanGate {
    enum Result: Equatable {
        case code(String)
        case unrelated
    }

    private enum State { case paused, scanning, finished }
    private var state: State = .paused
    private var showedHint = false

    mutating func resume() {
        if state != .finished { state = .scanning }
    }

    mutating func pause() {
        if state != .finished { state = .paused }
    }

    mutating func finish() { state = .finished }

    mutating func ingest(_ payloads: [String]) -> Result? {
        guard state == .scanning, !payloads.isEmpty else { return nil }
        for payload in payloads {
            if let code = PairingQR.candidate(payload) {
                finish()
                return .code(code)
            }
        }
        guard !showedHint else { return nil }
        showedHint = true
        return .unrelated
    }
}
