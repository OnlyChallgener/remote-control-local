/// A display switch stays blocked until the fresh connection reports the requested display
/// and presents a frame after that report.
struct MonitorSwitchGate {
    struct Target: Equatable {
        let displayID: String

        init(_ monitor: MonitorInfo) {
            displayID = monitor.displayID
        }

        func matches(_ monitor: MonitorInfo) -> Bool {
            // Indices may be renumbered when a display is added or closed.
            !displayID.isEmpty && displayID == monitor.displayID
        }
    }

    enum Step: Equatable { case waitingForFocus, waitingForDisplay, waitingForPicture }

    private(set) var target: Target?
    private(set) var step: Step?
    var isPending: Bool { step != nil }

    private(set) var keepsLivePreview = false

    mutating func requestFocus(_ monitor: MonitorInfo, liveDisplay: MonitorInfo? = nil) {
        keepsLivePreview = liveDisplay.map { Target(monitor).matches($0) } ?? false
        target = Target(monitor)
        step = .waitingForFocus
    }

    enum FocusResult { case wait, keepStream, reconnect }

    mutating func focusReport(_ monitor: MonitorInfo?, captureChanged: Bool) -> FocusResult {
        guard step == .waitingForFocus else { return .wait }
        // Once capture changed, later reports cannot make queued datagrams safe again.
        if captureChanged || !matches(monitor) { keepsLivePreview = false }
        guard matches(monitor) else { return .wait }
        return keepsLivePreview ? .keepStream : .reconnect
    }

    mutating func requestFreshConnection(_ monitor: MonitorInfo) {
        target = Target(monitor)
        keepsLivePreview = false
        step = .waitingForDisplay
    }

    func matches(_ monitor: MonitorInfo?) -> Bool {
        guard let target, !target.displayID.isEmpty, let monitor else { return false }
        return target.matches(monitor)
    }

    mutating func confirmFreshDisplay(_ monitor: MonitorInfo?) -> Bool {
        guard step == .waitingForDisplay, matches(monitor) else { return false }
        step = .waitingForPicture
        return true
    }

    var awaitsFreshPicture: Bool { step == .waitingForPicture }

    mutating func reset() {
        target = nil
        keepsLivePreview = false
        step = nil
    }
}
