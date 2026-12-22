import Foundation

/// Bounds the sum of PCM awaiting scheduling and PCM still awaiting rendering. The caller
/// serializes access and releases each admitted packet at render completion or upon discard.
struct AudioQueueBudget {
    private static let highMs = 100.0
    private static let lowMs = 60.0
    private(set) var queuedMs = 0.0
    private var draining = false

    mutating func admit(_ packetMs: Double) -> Bool {
        guard packetMs > 0, packetMs <= Self.highMs else { return false }
        if draining {
            guard queuedMs <= Self.lowMs else { return false }
            draining = false
        }
        guard queuedMs + packetMs <= Self.highMs else {
            draining = true
            return false
        }
        queuedMs += packetMs
        return true
    }

    mutating func release(_ packetMs: Double) {
        queuedMs = max(0, queuedMs - packetMs)
    }
}
