/// GCMouse 的 Y 轴向上，Windows 的 Y 轴向下。保留不足一个单位的位移，避免慢移时丢步。
struct RelativeMouseMotion {
    private var x = 0.0
    private var y = 0.0

    mutating func consume(dx: Float, dy: Float) -> (x: Int, y: Int) {
        guard dx.isFinite, dy.isFinite else { return (0, 0) }
        let px = Self.take(Double(dx), remainder: &x)
        let py = Self.take(-Double(dy), remainder: &y)
        return (px, py)
    }

    // iPadOS 第一轴为纵滚（向上为负），第二轴为横滚（向右为正）。
    mutating func wheel(first: Float, second: Float) -> (horizontal: Int, vertical: Int) {
        let step = consume(dx: second * 120, dy: first * 120)
        return (step.x, step.y)
    }

    private static func take(_ value: Double, remainder: inout Double) -> Int {
        let total = value + remainder
        let whole = total.rounded(.towardZero)
        remainder = total - whole
        return Int(min(max(whole, Double(Int16.min)), Double(Int16.max)))
    }
}
