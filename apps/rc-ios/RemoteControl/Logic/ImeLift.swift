import CoreGraphics

enum ImeLift {
    /// Floating keyboards leave the bottom edge usable. A docked keyboard covers most of it.
    static func bottomOcclusion(keyboard: CGRect, bounds: CGRect) -> CGFloat {
        let overlap = bounds.intersection(keyboard)
        guard !overlap.isEmpty, overlap.maxY >= bounds.maxY - 1,
              overlap.width >= bounds.width * 0.7 else { return 0 }
        return overlap.height
    }

    /// Vertical offset in view points that keeps the typing focus between the key bar and keyboard.
    static func compute(
        focusNorm: CGPoint, container: CGSize, stream: CGSize, scale: CGFloat, pan: CGPoint,
        topCovered: CGFloat, bottomCovered: CGFloat, margin: CGFloat = 20
    ) -> CGFloat {
        guard bottomCovered > 0 || topCovered > 0, container.height > 0,
              let cur = ViewMapping.streamToScreen(focusNorm, container: container, stream: stream,
                                                   scale: scale, pan: pan) else { return 0 }
        let visibleTop = topCovered + margin
        let visibleBottom = max(container.height - bottomCovered - margin, visibleTop)
        if cur.y > visibleBottom { return -min(cur.y - visibleBottom, bottomCovered) }
        if cur.y < visibleTop { return min(visibleTop - cur.y, topCovered) }
        return 0
    }
}
