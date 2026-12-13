import AppKit
import CoreGraphics
import Foundation
import SwiftUI

/// Renders any shared `CrossPasteIcon` (Material Symbols Rounded / RoundedFilled or custom SVG)
/// with automatic SwiftUI foreground tinting for monochrome icons and original colors for multicolor icons.
public struct CrossPasteIconView: View {
    public let icon: CrossPasteIcon
    public let size: CGFloat

    public init(_ icon: CrossPasteIcon, size: CGFloat = 16) {
        self.icon = icon
        self.size = size
    }

    public var body: some View {
        Group {
            switch icon.renderMode {
            case let .monochromeFill(layers):
                ZStack {
                    ForEach(Array(layers.enumerated()), id: \.offset) { index, layer in
                        CrossPasteIconLayerShape(icon: icon, layerIndex: index)
                            .fill(style: FillStyle(eoFill: layer.evenOdd))
                            .opacity(layer.opacity)
                    }
                }
            case let .monochromeStroke(_, strokeWidth):
                CrossPasteIconStrokeShape(icon: icon)
                    .stroke(
                        style: StrokeStyle(
                            lineWidth: strokeWidth * (size / 24.0),
                            lineCap: .round,
                            lineJoin: .round
                        )
                    )
            case let .multicolor(svgMarkup):
                if let nsImage = CrossPasteIconCache.shared.multicolorImage(for: icon, svgMarkup: svgMarkup) {
                    Image(nsImage: nsImage)
                        .resizable()
                        .interpolation(.high)
                        .aspectRatio(contentMode: .fit)
                }
            }
        }
        .frame(width: size, height: size)
        .accessibilityHidden(true)
    }
}

private struct CrossPasteIconStrokeShape: Shape {
    let icon: CrossPasteIcon

    func path(in rect: CGRect) -> Path {
        guard let cgPath = CrossPasteIconCache.shared.strokeCGPath(for: icon) else {
            return Path()
        }
        return scaledPath(cgPath, in: rect)
    }
}

private struct CrossPasteIconLayerShape: Shape {
    let icon: CrossPasteIcon
    let layerIndex: Int

    func path(in rect: CGRect) -> Path {
        let paths = CrossPasteIconCache.shared.fillCGPaths(for: icon)
        guard layerIndex < paths.count else { return Path() }
        return scaledPath(paths[layerIndex], in: rect)
    }
}

private func scaledPath(_ cgPath: CGPath, in rect: CGRect) -> Path {
    let scale = min(rect.width, rect.height) / 24.0
    let dx = rect.minX + (rect.width - 24.0 * scale) / 2.0
    let dy = rect.minY + (rect.height - 24.0 * scale) / 2.0
    var transform = CGAffineTransform(translationX: dx, y: dy)
        .scaledBy(x: scale, y: scale)
    if let scaled = cgPath.copy(using: &transform) {
        return Path(scaled)
    }
    return Path(cgPath)
}

public extension CrossPasteIcon {
    /// Renders an AppKit `NSImage` (template image for monochrome icons when `tintColor` is nil).
    func nsImage(size: CGFloat = 16, tintColor: NSColor? = nil) -> NSImage? {
        switch renderMode {
        case let .monochromeFill(layers):
            let cgPaths = CrossPasteIconCache.shared.fillCGPaths(for: self)
            guard !cgPaths.isEmpty else { return nil }
            let imageSize = NSSize(width: size, height: size)
            let image = NSImage(size: imageSize, flipped: true) { rect in
                guard let ctx = NSGraphicsContext.current?.cgContext else { return false }
                let scale = min(rect.width, rect.height) / 24.0
                let dx = (rect.width - 24.0 * scale) / 2.0
                let dy = (rect.height - 24.0 * scale) / 2.0
                ctx.saveGState()
                ctx.translateBy(x: dx, y: dy)
                ctx.scaleBy(x: scale, y: scale)
                let color = (tintColor ?? .labelColor).cgColor
                for (cgPath, layer) in zip(cgPaths, layers) {
                    let layerColor = color.copy(alpha: color.alpha * CGFloat(layer.opacity)) ?? color
                    ctx.setFillColor(layerColor)
                    ctx.addPath(cgPath)
                    ctx.fillPath(using: layer.evenOdd ? .evenOdd : .winding)
                }
                ctx.restoreGState()
                return true
            }
            image.isTemplate = (tintColor == nil)
            return image

        case let .monochromeStroke(_, strokeWidth):
            guard let cgPath = CrossPasteIconCache.shared.strokeCGPath(for: self) else { return nil }
            let imageSize = NSSize(width: size, height: size)
            let image = NSImage(size: imageSize, flipped: true) { rect in
                guard let ctx = NSGraphicsContext.current?.cgContext else { return false }
                let scale = min(rect.width, rect.height) / 24.0
                let dx = (rect.width - 24.0 * scale) / 2.0
                let dy = (rect.height - 24.0 * scale) / 2.0
                ctx.saveGState()
                ctx.translateBy(x: dx, y: dy)
                ctx.scaleBy(x: scale, y: scale)
                ctx.addPath(cgPath)
                let color = (tintColor ?? .labelColor).cgColor
                ctx.setStrokeColor(color)
                ctx.setLineWidth(strokeWidth)
                ctx.setLineCap(.round)
                ctx.setLineJoin(.round)
                ctx.strokePath()
                ctx.restoreGState()
                return true
            }
            image.isTemplate = (tintColor == nil)
            return image

        case let .multicolor(svgMarkup):
            guard let base = CrossPasteIconCache.shared.multicolorImage(for: self, svgMarkup: svgMarkup) else {
                return nil
            }
            let srcSize = base.size
            guard srcSize.width > 0, srcSize.height > 0 else {
                return base
            }
            let canvasSize = NSSize(width: size, height: size)
            return NSImage(size: canvasSize, flipped: false) { rect in
                let scale = min(rect.width / srcSize.width, rect.height / srcSize.height)
                let drawWidth = srcSize.width * scale
                let drawHeight = srcSize.height * scale
                let drawRect = NSRect(
                    x: rect.minX + (rect.width - drawWidth) / 2.0,
                    y: rect.minY + (rect.height - drawHeight) / 2.0,
                    width: drawWidth,
                    height: drawHeight
                )
                base.draw(in: drawRect, from: .zero, operation: .sourceOver, fraction: 1.0)
                return true
            }
        }
    }
}

final class CrossPasteIconCache: @unchecked Sendable {
    static let shared = CrossPasteIconCache()

    private let lock = NSLock()
    private var fillPathCache: [CrossPasteIcon: [CGPath]] = [:]
    private var strokePathCache: [CrossPasteIcon: CGPath] = [:]
    private var multicolorCache: [CrossPasteIcon: NSImage] = [:]

    func fillCGPaths(for icon: CrossPasteIcon) -> [CGPath] {
        lock.lock()
        if let cached = fillPathCache[icon] {
            lock.unlock()
            return cached
        }
        lock.unlock()

        guard case let .monochromeFill(layers) = icon.renderMode else {
            return []
        }

        let parsed = layers.map { SVGPathParser.parse($0.pathData) }
        lock.lock()
        fillPathCache[icon] = parsed
        lock.unlock()
        return parsed
    }

    func strokeCGPath(for icon: CrossPasteIcon) -> CGPath? {
        lock.lock()
        if let cached = strokePathCache[icon] {
            lock.unlock()
            return cached
        }
        lock.unlock()

        guard case let .monochromeStroke(data, _) = icon.renderMode else {
            return nil
        }

        let parsed = SVGPathParser.parse(data)
        lock.lock()
        strokePathCache[icon] = parsed
        lock.unlock()
        return parsed
    }

    func multicolorImage(for icon: CrossPasteIcon, svgMarkup: String) -> NSImage? {
        lock.lock()
        if let cached = multicolorCache[icon] {
            lock.unlock()
            return cached
        }
        lock.unlock()

        guard let data = svgMarkup.data(using: .utf8),
              let image = NSImage(data: data),
              image.isValid
        else {
            return nil
        }

        lock.lock()
        multicolorCache[icon] = image
        lock.unlock()
        return image
    }
}

/// Lightweight SVG 1.1 path `d` parser producing a `CGPath` in the normalized 24x24 coordinate space.
public enum SVGPathParser {
    public static func parse(_ data: String) -> CGPath {
        let path = CGMutablePath()
        let bytes = Array(data.utf8)
        let count = bytes.count
        var i = 0

        var current = CGPoint.zero
        var subpathStart = CGPoint.zero
        var lastCubicControl: CGPoint?
        var lastQuadControl: CGPoint?
        var command: UInt8 = 0

        @inline(__always)
        func skipSeparators() {
            while i < count {
                let c = bytes[i]
                if c == 32 || c == 9 || c == 10 || c == 13 || c == 44 { // space, \t, \n, \r, ','
                    i += 1
                } else {
                    break
                }
            }
        }

        @inline(__always)
        func isCommand(_ c: UInt8) -> Bool {
            switch c {
            case 65, 67, 72, 76, 77, 81, 83, 84, 86, 90, // A C H L M Q S T V Z
                 97, 99, 104, 108, 109, 113, 115, 116, 118, 122: // a c h l m q s t v z
                return true
            default:
                return false
            }
        }

        func hasNextNumber() -> Bool {
            skipSeparators()
            guard i < count else { return false }
            let c = bytes[i]
            return (c >= 48 && c <= 57) || c == 43 || c == 45 || c == 46 // 0-9 + - .
        }

        func nextNumber() -> CGFloat? {
            skipSeparators()
            guard i < count else { return nil }
            let start = i
            if bytes[i] == 43 || bytes[i] == 45 { i += 1 }
            var sawDigit = false
            while i < count, bytes[i] >= 48, bytes[i] <= 57 {
                sawDigit = true
                i += 1
            }
            if i < count, bytes[i] == 46 {
                i += 1
                while i < count, bytes[i] >= 48, bytes[i] <= 57 {
                    sawDigit = true
                    i += 1
                }
            }
            guard sawDigit else {
                i = start
                return nil
            }
            if i < count, bytes[i] == 69 || bytes[i] == 101 { // E / e
                let expPos = i
                i += 1
                if i < count, bytes[i] == 43 || bytes[i] == 45 { i += 1 }
                var sawExpDigit = false
                while i < count, bytes[i] >= 48, bytes[i] <= 57 {
                    sawExpDigit = true
                    i += 1
                }
                if !sawExpDigit {
                    i = expPos
                }
            }
            guard let str = String(bytes: bytes[start..<i], encoding: .ascii),
                  let val = Double(str)
            else {
                return nil
            }
            return CGFloat(val)
        }

        func nextFlag() -> Bool? {
            skipSeparators()
            guard i < count else { return nil }
            let c = bytes[i]
            if c == 48 { // '0'
                i += 1
                return false
            }
            if c == 49 { // '1'
                i += 1
                return true
            }
            return nil
        }

        while i < count {
            skipSeparators()
            guard i < count else { break }

            if isCommand(bytes[i]) {
                command = bytes[i]
                i += 1
            } else if command == 0 {
                break
            }

            let isRel = command >= 97
            let upper = isRel ? command - 32 : command

            switch upper {
            case 90: // Z
                path.closeSubpath()
                current = subpathStart
                lastCubicControl = nil
                lastQuadControl = nil
                command = 0

            case 77: // M
                var first = true
                while hasNextNumber() {
                    guard let x0 = nextNumber(), let y0 = nextNumber() else { break }
                    let pt = isRel ? CGPoint(x: current.x + x0, y: current.y + y0) : CGPoint(x: x0, y: y0)
                    if first {
                        path.move(to: pt)
                        subpathStart = pt
                        first = false
                    } else {
                        path.addLine(to: pt)
                    }
                    current = pt
                    lastCubicControl = nil
                    lastQuadControl = nil
                }
                command = isRel ? 108 : 76 // l / L

            case 76: // L
                while hasNextNumber() {
                    guard let x0 = nextNumber(), let y0 = nextNumber() else { break }
                    let pt = isRel ? CGPoint(x: current.x + x0, y: current.y + y0) : CGPoint(x: x0, y: y0)
                    path.addLine(to: pt)
                    current = pt
                    lastCubicControl = nil
                    lastQuadControl = nil
                }

            case 72: // H
                while hasNextNumber() {
                    guard let x0 = nextNumber() else { break }
                    let pt = CGPoint(x: isRel ? current.x + x0 : x0, y: current.y)
                    path.addLine(to: pt)
                    current = pt
                    lastCubicControl = nil
                    lastQuadControl = nil
                }

            case 86: // V
                while hasNextNumber() {
                    guard let y0 = nextNumber() else { break }
                    let pt = CGPoint(x: current.x, y: isRel ? current.y + y0 : y0)
                    path.addLine(to: pt)
                    current = pt
                    lastCubicControl = nil
                    lastQuadControl = nil
                }

            case 67: // C
                while hasNextNumber() {
                    guard let x1 = nextNumber(), let y1 = nextNumber(),
                          let x2 = nextNumber(), let y2 = nextNumber(),
                          let x = nextNumber(), let y = nextNumber()
                    else { break }
                    let c1 = isRel ? CGPoint(x: current.x + x1, y: current.y + y1) : CGPoint(x: x1, y: y1)
                    let c2 = isRel ? CGPoint(x: current.x + x2, y: current.y + y2) : CGPoint(x: x2, y: y2)
                    let pt = isRel ? CGPoint(x: current.x + x, y: current.y + y) : CGPoint(x: x, y: y)
                    path.addCurve(to: pt, control1: c1, control2: c2)
                    current = pt
                    lastCubicControl = c2
                    lastQuadControl = nil
                }

            case 83: // S
                while hasNextNumber() {
                    guard let x2 = nextNumber(), let y2 = nextNumber(),
                          let x = nextNumber(), let y = nextNumber()
                    else { break }
                    let c1: CGPoint
                    if let prev = lastCubicControl {
                        c1 = CGPoint(x: 2 * current.x - prev.x, y: 2 * current.y - prev.y)
                    } else {
                        c1 = current
                    }
                    let c2 = isRel ? CGPoint(x: current.x + x2, y: current.y + y2) : CGPoint(x: x2, y: y2)
                    let pt = isRel ? CGPoint(x: current.x + x, y: current.y + y) : CGPoint(x: x, y: y)
                    path.addCurve(to: pt, control1: c1, control2: c2)
                    current = pt
                    lastCubicControl = c2
                    lastQuadControl = nil
                }

            case 81: // Q
                while hasNextNumber() {
                    guard let x1 = nextNumber(), let y1 = nextNumber(),
                          let x = nextNumber(), let y = nextNumber()
                    else { break }
                    let ctrl = isRel ? CGPoint(x: current.x + x1, y: current.y + y1) : CGPoint(x: x1, y: y1)
                    let pt = isRel ? CGPoint(x: current.x + x, y: current.y + y) : CGPoint(x: x, y: y)
                    path.addQuadCurve(to: pt, control: ctrl)
                    current = pt
                    lastQuadControl = ctrl
                    lastCubicControl = nil
                }

            case 84: // T
                while hasNextNumber() {
                    guard let x = nextNumber(), let y = nextNumber() else { break }
                    let ctrl: CGPoint
                    if let prev = lastQuadControl {
                        ctrl = CGPoint(x: 2 * current.x - prev.x, y: 2 * current.y - prev.y)
                    } else {
                        ctrl = current
                    }
                    let pt = isRel ? CGPoint(x: current.x + x, y: current.y + y) : CGPoint(x: x, y: y)
                    path.addQuadCurve(to: pt, control: ctrl)
                    current = pt
                    lastQuadControl = ctrl
                    lastCubicControl = nil
                }

            case 65: // A
                while hasNextNumber() {
                    guard let rx = nextNumber(), let ry = nextNumber(),
                          let rot = nextNumber(),
                          let largeArc = nextFlag(), let sweep = nextFlag(),
                          let x = nextNumber(), let y = nextNumber()
                    else { break }
                    let end = isRel ? CGPoint(x: current.x + x, y: current.y + y) : CGPoint(x: x, y: y)
                    addSvgArc(
                        to: path,
                        from: current,
                        to: end,
                        rx: rx,
                        ry: ry,
                        xAxisRotationDegrees: rot,
                        largeArc: largeArc,
                        sweep: sweep
                    )
                    current = end
                    lastCubicControl = nil
                    lastQuadControl = nil
                }

            default:
                break
            }
        }

        return path
    }

    /// W3C SVG 1.1 Implementation Notes F.6.5 / F.6.6 elliptical arc to cubic Bezier conversion.
    private static func addSvgArc(
        to path: CGMutablePath,
        from start: CGPoint,
        to end: CGPoint,
        rx rxIn: CGFloat,
        ry ryIn: CGFloat,
        xAxisRotationDegrees: CGFloat,
        largeArc: Bool,
        sweep: Bool
    ) {
        if start == end { return }
        var rx = abs(rxIn)
        var ry = abs(ryIn)
        if rx < 1e-6 || ry < 1e-6 {
            path.addLine(to: end)
            return
        }

        let phi = xAxisRotationDegrees * .pi / 180.0
        let cosPhi = cos(phi)
        let sinPhi = sin(phi)

        let dx2 = (start.x - end.x) / 2.0
        let dy2 = (start.y - end.y) / 2.0
        let x1p = cosPhi * dx2 + sinPhi * dy2
        let y1p = -sinPhi * dx2 + cosPhi * dy2

        let lambda = (x1p * x1p) / (rx * rx) + (y1p * y1p) / (ry * ry)
        if lambda > 1.0 {
            let root = sqrt(lambda)
            rx *= root
            ry *= root
        }

        let rx2 = rx * rx
        let ry2 = ry * ry
        let x1p2 = x1p * x1p
        let y1p2 = y1p * y1p
        let num = max(0.0, rx2 * ry2 - rx2 * y1p2 - ry2 * x1p2)
        let den = rx2 * y1p2 + ry2 * x1p2
        let factor = (largeArc == sweep ? -1.0 : 1.0) * sqrt(den > 0 ? num / den : 0.0)
        let cxp = factor * (rx * y1p / ry)
        let cyp = factor * (-ry * x1p / rx)

        let cx = cosPhi * cxp - sinPhi * cyp + (start.x + end.x) / 2.0
        let cy = sinPhi * cxp + cosPhi * cyp + (start.y + end.y) / 2.0

        func angle(_ ux: CGFloat, _ uy: CGFloat, _ vx: CGFloat, _ vy: CGFloat) -> CGFloat {
            let dot = ux * vx + uy * vy
            let len = sqrt(ux * ux + uy * uy) * sqrt(vx * vx + vy * vy)
            let clamped = max(-1.0, min(1.0, len > 0 ? dot / len : 0.0))
            let sign: CGFloat = (ux * vy - uy * vx) < 0 ? -1.0 : 1.0
            return sign * acos(clamped)
        }

        let ux = (x1p - cxp) / rx
        let uy = (y1p - cyp) / ry
        let vx = (-x1p - cxp) / rx
        let vy = (-y1p - cyp) / ry

        let theta1 = angle(1, 0, ux, uy)
        var dTheta = angle(ux, uy, vx, vy)
        if !sweep && dTheta > 0 {
            dTheta -= 2.0 * .pi
        } else if sweep && dTheta < 0 {
            dTheta += 2.0 * .pi
        }

        let segments = max(1, Int(ceil(abs(dTheta) / (.pi / 2.0))))
        let delta = dTheta / CGFloat(segments)
        let alpha = (4.0 / 3.0) * tan(delta / 4.0)

        for seg in 0..<segments {
            let t1 = theta1 + CGFloat(seg) * delta
            let t2 = t1 + delta
            let cosT1 = cos(t1), sinT1 = sin(t1)
            let cosT2 = cos(t2), sinT2 = sin(t2)

            let p1x = cosT1 - alpha * sinT1
            let p1y = sinT1 + alpha * cosT1
            let p2x = cosT2 + alpha * sinT2
            let p2y = sinT2 - alpha * cosT2

            func mapPoint(_ px: CGFloat, _ py: CGFloat) -> CGPoint {
                CGPoint(
                    x: cosPhi * rx * px - sinPhi * ry * py + cx,
                    y: sinPhi * rx * px + cosPhi * ry * py + cy
                )
            }

            path.addCurve(
                to: mapPoint(cosT2, sinT2),
                control1: mapPoint(p1x, p1y),
                control2: mapPoint(p2x, p2y)
            )
        }
    }
}
