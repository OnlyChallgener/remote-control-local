import CoreGraphics

enum PencilTilt {
    /// Converts altitude in radians and a view-space azimuth into Windows pen tilt degrees.
    static func tiltDegrees(altitudeAngle: CGFloat, azimuthUnitVector: CGVector) -> (x: Int, y: Int) {
        let dx = azimuthUnitVector.dx, dy = azimuthUnitVector.dy
        guard altitudeAngle.isFinite, dx.isFinite, dy.isFinite else { return (0, 0) }
        let altitude = min(max(altitudeAngle, 0), .pi / 2)
        let length = hypot(dx, dy)
        guard altitude < .pi / 2 - 1e-4, length.isFinite, length > 1e-8 else { return (0, 0) }
        let horizontal = cos(altitude), vertical = sin(altitude)
        func degrees(_ component: CGFloat) -> Int {
            guard component != 0 else { return 0 }
            let angle = atan2(component / length * horizontal, vertical) * 180 / .pi
            return Int(min(max(angle.rounded(), -90), 90))
        }
        return (degrees(dx), degrees(dy))
    }
}
