import Foundation
import Network

/// iOS asks once for Local Network access. When it is denied, LAN discovery and direct paths to
/// computers on the same network fail without any error the engine could report. A UDP
/// connection to a LAN address shows it: a denied app's connection waits with
/// kDNSServiceErr_PolicyDenied.
enum LocalNetworkProbe {
    enum Outcome { case allowed, denied, unknown }

    /// kDNSServiceErr_PolicyDenied in dns_sd.h.
    private static let policyDenied: Int32 = -65570

    /// Probes `host` (any address on the local subnet) and reports on the main queue.
    static func probe(host: String, completion: @escaping (Outcome) -> Void) {
        let queue = DispatchQueue(label: "rc.lanprobe")
        let connection = NWConnection(host: NWEndpoint.Host(host), port: 9, using: .udp)
        var finished = false
        // Runs on `queue` only, so `finished` needs no lock.
        func finish(_ outcome: Outcome) {
            guard !finished else { return }
            finished = true
            connection.stateUpdateHandler = nil
            connection.cancel()
            DispatchQueue.main.async { completion(outcome) }
        }
        connection.stateUpdateHandler = { state in
            switch state {
            case .ready:
                finish(.allowed)
            case .waiting(let error), .failed(let error):
                if connection.currentPath?.unsatisfiedReason == .localNetworkDenied {
                    finish(.denied)
                } else if case .dns(let code) = error, code == policyDenied {
                    finish(.denied)
                } else if case .failed = state {
                    finish(.unknown)
                }
            default:
                break
            }
        }
        connection.start(queue: queue)
        queue.asyncAfter(deadline: .now() + 3) { finish(.unknown) }
    }
}
