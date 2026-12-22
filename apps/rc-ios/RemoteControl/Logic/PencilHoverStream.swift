import CoreGraphics
import Foundation

/// 首帧立即发；之后只保留最新位置。距离只影响本地预览，不占网络带宽。
struct PencilHoverStream {
    struct Packet: Equatable {
        let position: CGPoint
        let tiltX: Int
        let tiltY: Int
        let erasing: Bool

        init(_ sample: PencilHoverSample, erasing: Bool) {
            position = sample.normalized
            tiltX = sample.tiltX
            tiltY = sample.tiltY
            self.erasing = erasing
        }
    }

    private(set) var latest: PencilHoverSample?
    private(set) var pending: Packet?
    private var last: Packet?
    private var lastTime: TimeInterval = 0

    mutating func offer(_ sample: PencilHoverSample, erasing: Bool, now: TimeInterval) -> Packet? {
        latest = sample
        let packet = Packet(sample, erasing: erasing)
        pending = packet == last ? nil : packet
        return flush(now: now)
    }

    mutating func flush(now: TimeInterval) -> Packet? {
        guard let packet = pending, last == nil || now >= lastTime + 1.0 / 30 else { return nil }
        last = packet
        lastTime = now
        pending = nil
        return packet
    }

    mutating func reset() { self = Self() }
}
