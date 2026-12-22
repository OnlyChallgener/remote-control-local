import CoreGraphics

/// 本地预览与远端悬停共用同一个落点；黑边不映射到显示器边缘。
struct PencilHoverSample: Equatable {
    let point: CGPoint
    let normalized: CGPoint
    let frame: CGRect
    let angle: CGFloat
    let aspect: CGFloat
    let tiltX: Int
    let tiltY: Int

    let opacity: Float

    init?(point: CGPoint, frame: CGRect, altitude: CGFloat, azimuth: CGFloat, distance: CGFloat = 0) {
        opacity = Float(1 - 0.35 * (distance.isFinite ? min(max(distance, 0), 1) : 0))
        guard point.x.isFinite, point.y.isFinite, frame.width > 0, frame.height > 0,
              frame.contains(point) else { return nil }
        self.point = point
        self.frame = frame
        normalized = CGPoint(x: (point.x - frame.minX) / frame.width, y: (point.y - frame.minY) / frame.height)
        let valid = altitude.isFinite && azimuth.isFinite
        let elevation = valid ? min(max(altitude, 0), .pi / 2) : .pi / 2
        angle = valid ? azimuth : 0
        aspect = max(0.36, sin(elevation))
        (tiltX, tiltY) = PencilTilt.tiltDegrees(altitudeAngle: elevation, azimuthUnitVector: CGVector(dx: cos(angle), dy: sin(angle)))
    }
}
