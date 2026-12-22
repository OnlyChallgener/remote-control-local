import CoreImage
import SwiftUI
import XCTest

final class KeyBarTopRowLayoutTests: XCTestCase {
    @MainActor
    func testControlsStayInsideTheirRows() throws {
        // Use the actual Layout with contrasting controls, so this also tests the anchor
        // passed to SwiftUI, not just the arithmetic that computes the placement point.
        for (width, stacked) in [(400, false), (272, false), (271, true)] {
            let row = KeyBarTopRowLayout(spacing: 8, primaryMinWidth: 144) {
                Color.red.frame(height: 36)
                Color.blue.frame(width: 120, height: 44)
            }
            .frame(width: CGFloat(width))
            .background(Color.white)
            let renderer = ImageRenderer(content: row)
            renderer.scale = 1
            let image = try XCTUnwrap(renderer.cgImage)
            let height = stacked ? 88 : 44
            XCTAssertEqual(image.height, height)
            let context = CIContext()
            let source = CIImage(cgImage: image)
            func assertColor(_ x: Int, _ yFromTop: Int, red: Bool, line: UInt = #line) {
                var pixel = [UInt8](repeating: 0, count: 4)
                let bounds = CGRect(x: x, y: height - 1 - yFromTop, width: 1, height: 1)
                context.render(source, toBitmap: &pixel, rowBytes: 4, bounds: bounds,
                               format: .RGBA8, colorSpace: CGColorSpace(name: CGColorSpace.sRGB))
                XCTAssertGreaterThan(pixel[red ? 0 : 2], 200, "width \(width)", line: line)
                XCTAssertLessThan(pixel[red ? 2 : 0], 80, "width \(width)", line: line)
            }
            let primaryWidth = stacked ? width : width - 128
            assertColor(2, 8, red: true)
            assertColor(primaryWidth - 3, 30, red: true)
            assertColor(width - 118, stacked ? 46 : 2, red: false)
            assertColor(width - 3, height - 3, red: false)
        }
    }
}
