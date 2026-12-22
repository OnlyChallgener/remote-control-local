/// Preserve the relative position of surviving cards across host Z-order updates on this hub visit.
enum WindowCardOrder {
    static func reconcile(shown: [RunningWindowItem], incoming: [RunningWindowItem]) -> [RunningWindowItem] {
        // Keep the latest data, not the previous card models. New windows lead in host order.
        let known = Set(shown.map(\.hwnd))
        var byID: [UInt64: RunningWindowItem] = [:]
        var fresh: [RunningWindowItem] = []
        for window in incoming where window.hwnd != 0 && byID[window.hwnd] == nil {
            byID[window.hwnd] = window
            if !known.contains(window.hwnd) { fresh.append(window) }
        }
        return fresh + shown.compactMap { byID[$0.hwnd] }
    }
}
