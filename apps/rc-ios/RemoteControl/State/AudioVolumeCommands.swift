import Foundation

/// Coalesces fast drag events per slider on the main queue, without reordering commits or mutes.
final class AudioVolumeCommands {
    enum Target { case local, host }

    private var latest: [Target: Int] = [:]
    private var senders: [Target: (Int, Bool) -> Void] = [:]
    private var pending: [Target: DispatchWorkItem] = [:]

    func update(_ value: Int, for target: Target, commit: Bool, send: @escaping (Int, Bool) -> Void) {
        if commit {
            cancel(target)
            send(value, true)
            return
        }
        latest[target] = value
        senders[target] = send
        guard pending[target] == nil else { return }
        let work = DispatchWorkItem { [weak self] in
            guard let self, let value = self.latest[target] else { return }
            self.pending.removeValue(forKey: target)
            self.senders[target]?(value, false)
        }
        pending[target] = work
        DispatchQueue.main.asyncAfter(deadline: .now() + .milliseconds(35), execute: work)
    }

    func cancel(_ target: Target) {
        latest.removeValue(forKey: target)
        senders.removeValue(forKey: target)
        pending.removeValue(forKey: target)?.cancel()
    }

    /// On suspension there might be no touch-up (e.g. a system interruption). Commit the last drag value.
    func flushAll() {
        for target in [Target.local, .host] {
            guard let value = latest[target], let send = senders[target] else { continue }
            cancel(target)
            send(value, true)
        }
    }

    func cancelAll() {
        cancel(.local)
        cancel(.host)
    }
}
