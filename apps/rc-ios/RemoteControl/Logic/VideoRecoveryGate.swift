/// Decoder-side recovery state. A keyframe can be accepted by the decoder queue before
/// it reaches the display queue; a display-side drop from an older chain must not undo it.
struct VideoRecoveryGate {
    private(set) var keyEpoch: UInt64 = 0
    private(set) var waitingForKeyframe = true
    private(set) var lastRequestAt: Double?
    private(set) var awaitingStreamInfo: Bool
    static let failuresBeforeNotice = 3
    var formatFailures = 0

    init(awaitingStreamInfo: Bool = false) {
        self.awaitingStreamInfo = awaitingStreamInfo
    }

    mutating func noteFormatFailure() -> Bool {
        formatFailures += 1
        return formatFailures == Self.failuresBeforeNotice
    }

    static func shouldReplaceLayer(terminal: Bool, firstFrameReported: Bool, failures: Int) -> Bool {
        terminal || (!firstFrameReported && failures >= 2)
    }

    mutating func acceptKeyframe() {
        keyEpoch &+= 1
        waitingForKeyframe = false
        lastRequestAt = nil
    }

    /// Starts the retry clock even when the host has not sent any frames yet.
    mutating func ensureRequested(now: Double) -> Bool {
        awaitingStreamInfo = false
        guard waitingForKeyframe, lastRequestAt == nil else { return false }
        lastRequestAt = now
        return true
    }

    /// Returns true when this broken chain needs an immediate request.
    mutating func loseFrame(after epoch: UInt64? = nil, now: Double) -> Bool {
        guard !awaitingStreamInfo else { return false }
        if let epoch, epoch != keyEpoch { return false }
        waitingForKeyframe = true
        return ensureRequested(now: now)
    }

    mutating func retryIfDue(now: Double, interval: Double) -> Bool {
        guard waitingForKeyframe, let lastRequestAt, now - lastRequestAt >= interval else { return false }
        self.lastRequestAt = now
        return true
    }
}

/// One automatic reconnect per uninterrupted wait for a picture, not per transport token.
struct FirstFrameDeadline {
    static let elevatedHintCode = 6
    private var retried = false

    static func shouldArm(connected: Bool, hasFirstFrame: Bool, hintCode: Int,
                          switching: Bool, background: Bool, noDisplay: Bool) -> Bool {
        let blockingHint = hintCode != 0 && hintCode != Self.elevatedHintCode
        return connected && !hasFirstFrame && !blockingHint && !switching && !background && !noDisplay
    }

    mutating func takeRetry() -> Bool {
        guard !retried else { return false }
        retried = true
        return true
    }
}
