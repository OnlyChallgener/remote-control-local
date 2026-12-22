import CoreGraphics
import Foundation

/// Optical bounding-box and fill-ratio metrics for a raw RGBA8888 app icon, matching Android's
/// `DockIconNormalizer` so full-bleed square tiles (Edge, VS Code) and free-form glyphs (Chrome,
/// Explorer, Settings) appear optically balanced on the floating macOS-style dock.
struct DockIconMetrics: Equatable {
    var minX: Int
    var minY: Int
    var maxX: Int
    var maxY: Int
    var visibleWidth: Int
    var visibleHeight: Int
    var fillRatio: CGFloat
    var targetFraction: CGFloat
    var scale: CGFloat
    var drawRect: CGRect
}

enum DockIconNormalizer {
    /// Output canvas size in pixels (`64 pt @2x`).
    static let outSize: Int = 128
    /// Minimum alpha (`0...255`) for a pixel to count toward the visible bounding box.
    static let alphaThreshold: UInt8 = 28
    /// Minimum alpha (`0...255`) for a pixel inside the bounding box to count toward the solid fill ratio.
    static let solidAlphaThreshold: UInt8 = 96

    /// Target fraction of `outSize` for a given bounding-box fill ratio (`0...1`).
    /// Full-bleed squares (`fillRatio ≈ 1.0`) scale to ~84% (`~107 px`); sparse silhouettes
    /// (`fillRatio ≈ 0.45`) scale up to ~90–94% (`~115–120 px`).
    static func targetFraction(forFillRatio fillRatio: CGFloat) -> CGFloat {
        let clampedFill = min(max(fillRatio, 0), 1)
        let raw = 0.96 - 0.13 * clampedFill
        return min(max(raw, 0.84), 0.94)
    }

    /// Analyzes an RGBA8888 pixel buffer (`width * height * 4` bytes, alpha at byte offset `+3`)
    /// and returns the visible bounding box and destination draw rect inside an `outSize × outSize` canvas.
    static func analyzeRGBA(
        width: Int,
        height: Int,
        rgba: UnsafeBufferPointer<UInt8>,
        canvasSize: Int = outSize
    ) -> DockIconMetrics? {
        guard width > 0, height > 0, canvasSize > 0, rgba.count >= width * height * 4 else {
            return nil
        }

        var minX = width
        var minY = height
        var maxX = -1
        var maxY = -1

        for y in 0..<height {
            let rowBase = y * width * 4
            for x in 0..<width {
                let a = rgba[rowBase + x * 4 + 3]
                if a >= alphaThreshold {
                    if x < minX { minX = x }
                    if x > maxX { maxX = x }
                    if y < minY { minY = y }
                    if y > maxY { maxY = y }
                }
            }
        }

        if maxX < minX || maxY < minY {
            return nil
        }

        let visW = max(maxX - minX + 1, 1)
        let visH = max(maxY - minY + 1, 1)

        var solidCount = 0
        for y in minY...maxY {
            let rowBase = y * width * 4
            for x in minX...maxX {
                if rgba[rowBase + x * 4 + 3] >= solidAlphaThreshold {
                    solidCount += 1
                }
            }
        }

        let boxArea = max(visW * visH, 1)
        let fillRatio = min(max(CGFloat(solidCount) / CGFloat(boxArea), 0), 1)
        let targetFrac = targetFraction(forFillRatio: fillRatio)
        let targetMaxSide = CGFloat(canvasSize) * targetFrac
        let maxSide = CGFloat(max(visW, visH))
        let scale = targetMaxSide / maxSide

        let dstW = CGFloat(visW) * scale
        let dstH = CGFloat(visH) * scale
        let dstX = (CGFloat(canvasSize) - dstW) * 0.5
        // -1px vertical bias leaves breathing room for the bottom silhouette drop shadow.
        let dstY = (CGFloat(canvasSize) - dstH) * 0.5 - 1.0

        return DockIconMetrics(
            minX: minX,
            minY: minY,
            maxX: maxX,
            maxY: maxY,
            visibleWidth: visW,
            visibleHeight: visH,
            fillRatio: fillRatio,
            targetFraction: targetFrac,
            scale: scale,
            drawRect: CGRect(x: dstX, y: dstY, width: dstW, height: dstH)
        )
    }

    /// Normalizes a `CGImage` into a 128×128 transparent dock icon with optical bounding-box
    /// scaling and a soft silhouette drop shadow. Safe to call on any background thread.
    static func normalize(_ src: CGImage) -> CGImage? {
        let w = src.width
        let h = src.height
        guard w > 0, h > 0 else { return nil }

        let colorSpace = CGColorSpaceCreateDeviceRGB()
        let bitmapInfo = CGImageAlphaInfo.premultipliedLast.rawValue | CGBitmapInfo.byteOrder32Big.rawValue
        var pixels = [UInt8](repeating: 0, count: w * h * 4)

        let rendered: Bool = pixels.withUnsafeMutableBytes { rawBuf in
            guard let base = rawBuf.baseAddress,
                  let ctx = CGContext(
                      data: base,
                      width: w,
                      height: h,
                      bitsPerComponent: 8,
                      bytesPerRow: w * 4,
                      space: colorSpace,
                      bitmapInfo: bitmapInfo
                  ) else {
                return false
            }
            ctx.draw(src, in: CGRect(x: 0, y: 0, width: w, height: h))
            return true
        }
        guard rendered else { return nil }

        let metrics: DockIconMetrics? = pixels.withUnsafeBufferPointer { buf in
            analyzeRGBA(width: w, height: h, rgba: buf, canvasSize: outSize)
        }
        guard let metrics else { return nil }

        let cropRect = CGRect(
            x: metrics.minX,
            y: metrics.minY,
            width: metrics.visibleWidth,
            height: metrics.visibleHeight
        )
        guard let cropped = src.cropping(to: cropRect) else { return nil }

        guard let outCtx = CGContext(
            data: nil,
            width: outSize,
            height: outSize,
            bitsPerComponent: 8,
            bytesPerRow: outSize * 4,
            space: colorSpace,
            bitmapInfo: bitmapInfo
        ) else {
            return nil
        }

        outCtx.interpolationQuality = .high
        // CoreGraphics origin is bottom-left; flip y so drawRect (top-left origin) maps accurately
        // and the drop shadow falls downward (+2.2 px in top-left coordinates = -2.2 px in CG y).
        let cgDrawRect = CGRect(
            x: metrics.drawRect.origin.x,
            y: CGFloat(outSize) - metrics.drawRect.origin.y - metrics.drawRect.height,
            width: metrics.drawRect.width,
            height: metrics.drawRect.height
        )
        let shadowColor = CGColor(
            colorSpace: colorSpace,
            components: [0, 0, 0, 0.34]
        )
        outCtx.saveGState()
        if let shadowColor {
            outCtx.setShadow(offset: CGSize(width: 0, height: -2.2), blur: 5.5, color: shadowColor)
        }
        outCtx.draw(cropped, in: cgDrawRect)
        outCtx.restoreGState()

        return outCtx.makeImage()
    }
}
