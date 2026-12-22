import UIKit

/// 只表示落点、倾角和工具，不代表 Windows 当前画笔的尺寸。
@MainActor
final class PencilHoverIndicator {
    let layer = CALayer()
    private let contour = CALayer()
    private let pen = CALayer()
    private let eraser = CALayer()
    private let dot = CAShapeLayer()

    init() {
        let circle = CGPath(ellipseIn: CGRect(x: -8, y: -8, width: 16, height: 16), transform: nil)
        let brokenRings = CGMutablePath()
        for radius: CGFloat in [7, 11] {
            brokenRings.move(to: CGPoint(x: radius * cos(CGFloat.pi / 5), y: radius * sin(CGFloat.pi / 5)))
            brokenRings.addArc(center: .zero, radius: radius, startAngle: .pi / 5, endAngle: 1.8 * .pi, clockwise: false)
        }
        for (group, path) in [(pen, circle), (eraser, brokenRings as CGPath)] {
            for (width, color) in [(CGFloat(3), UIColor.black), (CGFloat(1.3), UIColor.white)] {
                let ring = CAShapeLayer()
                ring.path = path
                ring.fillColor = nil
                ring.strokeColor = color.cgColor
                ring.lineWidth = width
                group.addSublayer(ring)
            }
            contour.addSublayer(group)
        }
        layer.addSublayer(contour)
        // 中心点不随倾角压扁，两种底色上都能对准同一像素位置。
        dot.path = CGPath(ellipseIn: CGRect(x: -1.25, y: -1.25, width: 2.5, height: 2.5), transform: nil)
        dot.fillColor = UIColor.white.cgColor
        dot.strokeColor = UIColor.black.cgColor
        dot.lineWidth = 1
        layer.addSublayer(dot)
        layer.isHidden = true
    }

    func show(_ sample: PencilHoverSample, erasing: Bool) {
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        layer.position = sample.point
        contour.opacity = sample.opacity
        contour.setAffineTransform(CGAffineTransform(rotationAngle: sample.angle).scaledBy(x: 1, y: sample.aspect))
        pen.isHidden = erasing
        eraser.isHidden = !erasing
        layer.isHidden = false
        CATransaction.commit()
    }

    func hide() {
        guard !layer.isHidden else { return }
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        layer.isHidden = true
        CATransaction.commit()
    }
}
