import CoreGraphics

enum PairingScanGeometry {
    static func guide(in bounds: CGRect) -> CGRect {
        let side = min(360, bounds.width * 0.84, bounds.height * 0.82)
        return CGRect(x: bounds.midX - side / 2, y: bounds.midY - side / 2, width: side, height: side)
    }

    static func normalizedRegion(_ rect: CGRect) -> CGRect? {
        guard rect.minX.isFinite, rect.minY.isFinite, rect.width.isFinite, rect.height.isFinite else { return nil }
        let region = rect.intersection(CGRect(x: 0, y: 0, width: 1, height: 1))
        return region.isEmpty ? nil : region
    }
}
