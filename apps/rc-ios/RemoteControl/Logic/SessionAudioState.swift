import Foundation

/// Per-computer audio settings reported by the engine. Local volume applies only to the stream.
struct SessionAudioState: Decodable, Equatable {
    var enabled = true
    var volume = 100
    var lastNonzeroVol = 100
    var channels = 2
    var lossless = false
    var activeRateHz = 48_000
    var hostVolume = 100
    var hostLastNonzeroVol = 100

    var displayVolume: Int { enabled ? volume : 0 }
    var isAudible: Bool { displayVolume > 0 }

    var statusSummary: String {
        var parts: [String]
        if isAudible {
            parts = [lossless ? "无损 PCM" : "Opus", channels == 1 ? "单声道" : "立体声"]
            if activeRateHz > 0 {
                let rate = Double(activeRateHz) / 1000
                parts.append("\(rate.formatted(.number.precision(.fractionLength(0...1)))) kHz")
            }
        } else {
            parts = ["未传回本机"]
        }
        if hostVolume == 0 { parts.append("对方已静音") }
        return parts.joined(separator: " · ")
    }

    enum CodingKeys: String, CodingKey {
        case enabled, volume, lastNonzeroVol, channels, lossless, activeRateHz, hostVolume, hostLastNonzeroVol
    }

    init() {}

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        enabled = try c.decodeIfPresent(Bool.self, forKey: .enabled) ?? true
        volume = Self.clampVolume(try c.decodeIfPresent(Int.self, forKey: .volume) ?? 100)
        lastNonzeroVol = max(1, Self.clampVolume(try c.decodeIfPresent(Int.self, forKey: .lastNonzeroVol) ?? 100))
        channels = try c.decodeIfPresent(Int.self, forKey: .channels) == 1 ? 1 : 2
        lossless = try c.decodeIfPresent(Bool.self, forKey: .lossless) ?? false
        activeRateHz = max(0, try c.decodeIfPresent(Int.self, forKey: .activeRateHz) ?? 48_000)
        hostVolume = Self.clampVolume(try c.decodeIfPresent(Int.self, forKey: .hostVolume) ?? 100)
        hostLastNonzeroVol = max(1, Self.clampVolume(try c.decodeIfPresent(Int.self, forKey: .hostLastNonzeroVol) ?? 100))
    }

    static func clampVolume(_ value: Int) -> Int { min(max(value, 0), 100) }

    mutating func applyLocalVolume(_ value: Int) {
        volume = Self.clampVolume(value)
        enabled = volume > 0
        if volume > 0 { lastNonzeroVol = volume }
    }

    mutating func applyHostVolume(_ value: Int) {
        hostVolume = Self.clampVolume(value)
        if hostVolume > 0 { hostLastNonzeroVol = hostVolume }
    }
}
