import CoreGraphics
import SwiftUI

/// 1:1 SwiftUI port of Kotlin `CrossPasteGlyph.kt` and `CrossPasteLogoView.kt`:
/// draws the CrossPaste clipboard glyph as a continuous self-tracing pen stroke on the brand tile.
public enum CrossPasteGlyphMetrics {
    public static let viewport: CGFloat = 801
    public static let glyphOffsetX: CGFloat = 143
    public static let glyphOffsetY: CGFloat = 81
    public static let outlineWidth: CGFloat = 44
    public static let textLineWidth: CGFloat = 52
    public static let shoulderFadeLength: CGFloat = 40
    public static let traceDurationSeconds: Double = 1.6

    public struct StrokeSpec: Sendable {
        public let path: Path
        public let lineWidth: CGFloat
        public let lineCap: CGLineCap
        public let length: CGFloat

        public var partialLineCap: CGLineCap {
            lineCap == .round ? .round : .round
        }
    }

    public struct Geometry: Sendable {
        public let strokes: [StrokeSpec]
        public let strokeStartOffsets: [CGFloat]
        public let shoulder: Path
        public let shoulderAt: CGFloat
        public let totalLength: CGFloat
    }

    public static let geometry: Geometry = makeGeometry()

    private static func makeGeometry() -> Geometry {
        let clipCG = SVGPathParser.parse(
            "M341.462 83.414C341.462 37.345 303.976 0 257.734 0C211.493 0 174.006 37.344 174.006 83.415"
                + "V150.845C174.006 165.741 186.128 177.817 201.08 177.817H355.62"
        )
        let rightSideCG = SVGPathParser.parse(
            "M444.948 639C483.636 639 515 607.602 515 568.87V167.13"
                + "C515 128.398 483.636 97 444.948 97H356"
        )
        let leftSideCG = SVGPathParser.parse(
            "M70.158 96.99C31.41 96.99 0 128.389 0 167.12V568.87"
                + "C0 607.602 31.41 639 70.158 639H445"
        )
        let shoulderCG = SVGPathParser.parse(
            "M320 75c18.666.508 32.661.84 41.989.998 9.326.158 14.997.158 17.011 0V118"
                + "h-30.463c-15.727 0-28.483-12.791-28.511-28.587L320 75Z"
        )

        let leftSide = StrokeSpec(
            path: Path(leftSideCG),
            lineWidth: outlineWidth,
            lineCap: .round,
            length: approximatePathLength(leftSideCG)
        )
        let rightSide = StrokeSpec(
            path: Path(rightSideCG),
            lineWidth: outlineWidth,
            lineCap: .butt,
            length: approximatePathLength(rightSideCG)
        )
        let clip = StrokeSpec(
            path: Path(clipCG),
            lineWidth: outlineWidth,
            lineCap: .round,
            length: approximatePathLength(clipCG)
        )

        let textLines: [StrokeSpec] = [
            makeLine(x1: 102, x2: 414, y: 290),
            makeLine(x1: 102, x2: 414, y: 405),
            makeLine(x1: 101, x2: 272, y: 520),
        ]

        let strokes = [leftSide, rightSide, clip] + textLines
        var strokeStartOffsets: [CGFloat] = []
        strokeStartOffsets.reserveCapacity(strokes.count)
        var runningLength: CGFloat = 0
        for stroke in strokes {
            strokeStartOffsets.append(runningLength)
            runningLength += stroke.length
        }
        let totalLength = runningLength
        let shoulderAt = leftSide.length + rightSide.length - shoulderFadeLength

        return Geometry(
            strokes: strokes,
            strokeStartOffsets: strokeStartOffsets,
            shoulder: Path(shoulderCG),
            shoulderAt: shoulderAt,
            totalLength: totalLength
        )
    }

    private static func makeLine(x1: CGFloat, x2: CGFloat, y: CGFloat) -> StrokeSpec {
        var path = Path()
        path.move(to: CGPoint(x: x1, y: y))
        path.addLine(to: CGPoint(x: x2, y: y))
        return StrokeSpec(
            path: path,
            lineWidth: textLineWidth,
            lineCap: .round,
            length: abs(x2 - x1)
        )
    }

    /// Computes accurate arc length for lines and cubic/quadratic Bezier segments via subdivision.
    private static func approximatePathLength(_ cgPath: CGPath) -> CGFloat {
        var length: CGFloat = 0
        var current = CGPoint.zero
        var subpathStart = CGPoint.zero

        cgPath.applyWithBlock { elementPtr in
            let element = elementPtr.pointee
            switch element.type {
            case .moveToPoint:
                current = element.points[0]
                subpathStart = current
            case .addLineToPoint:
                let next = element.points[0]
                length += hypot(next.x - current.x, next.y - current.y)
                current = next
            case .addQuadCurveToPoint:
                let control = element.points[0]
                let end = element.points[1]
                length += quadBezierLength(from: current, control: control, to: end, steps: 24)
                current = end
            case .addCurveToPoint:
                let c1 = element.points[0]
                let c2 = element.points[1]
                let end = element.points[2]
                length += cubicBezierLength(from: current, control1: c1, control2: c2, to: end, steps: 32)
                current = end
            case .closeSubpath:
                length += hypot(subpathStart.x - current.x, subpathStart.y - current.y)
                current = subpathStart
            @unknown default:
                break
            }
        }
        return length
    }

    /// Approximates quadratic Bezier arc length using uniform chord subdivision.
    private static func quadBezierLength(
        from start: CGPoint,
        control: CGPoint,
        to end: CGPoint,
        steps: Int
    ) -> CGFloat {
        var total: CGFloat = 0
        var prev = start
        for i in 1 ... steps {
            let t = CGFloat(i) / CGFloat(steps)
            let mt = 1 - t
            let a = mt * mt
            let b = 2 * mt * t
            let c = t * t
            let pt = CGPoint(
                x: a * start.x + b * control.x + c * end.x,
                y: a * start.y + b * control.y + c * end.y
            )
            total += hypot(pt.x - prev.x, pt.y - prev.y)
            prev = pt
        }
        return total
    }

    /// Approximates cubic Bezier arc length using uniform chord subdivision.
    private static func cubicBezierLength(
        from start: CGPoint,
        control1: CGPoint,
        control2: CGPoint,
        to end: CGPoint,
        steps: Int
    ) -> CGFloat {
        var total: CGFloat = 0
        var prev = start
        for i in 1 ... steps {
            let t = CGFloat(i) / CGFloat(steps)
            let mt = 1 - t
            let mt2 = mt * mt
            let t2 = t * t
            let w0 = mt2 * mt
            let w1 = 3 * mt2 * t
            let w2 = 3 * mt * t2
            let w3 = t2 * t
            let px: CGFloat = w0 * start.x + w1 * control1.x
            let qx: CGFloat = w2 * control2.x + w3 * end.x
            let py: CGFloat = w0 * start.y + w1 * control1.y
            let qy: CGFloat = w2 * control2.y + w3 * end.y
            let pt = CGPoint(x: px + qx, y: py + qy)
            total += hypot(pt.x - prev.x, pt.y - prev.y)
            prev = pt
        }
        return total
    }
}

/// Pure-vector `Shape` transform for `CrossPasteGlyphMetrics` paths.
///
/// Using SwiftUI `Shape`/`Path` instead of `Canvas` avoids spinning up Metal/RenderBox (`RBLayer`)
/// and ColorSync LUT caches on macOS 26+, which otherwise allocate a ~256 MB transient graphics
/// heap pool (`32 × 8 MB` `owned unmapped (graphics)`) and ~6 MB persistent ColorSync tables even
/// for a tiny floating button icon.
struct CrossPasteGlyphPathShape: Shape {
    let sourcePath: Path
    let fraction: CGFloat

    static func viewportTransform(in rect: CGRect) -> CGAffineTransform {
        let side = min(rect.width, rect.height)
        guard side > 0 else { return .identity }
        let scale = side / CrossPasteGlyphMetrics.viewport
        let offsetX = (rect.width - side) / 2
        let offsetY = (rect.height - side) / 2
        return CGAffineTransform(translationX: offsetX, y: offsetY)
            .scaledBy(x: scale, y: scale)
            .translatedBy(
                x: CrossPasteGlyphMetrics.glyphOffsetX,
                y: CrossPasteGlyphMetrics.glyphOffsetY
            )
    }

    func path(in rect: CGRect) -> Path {
        let side = min(rect.width, rect.height)
        guard side > 0, fraction > 0 else { return Path() }
        let trimmed = fraction >= 1 ? sourcePath : sourcePath.trimmedPath(from: 0, to: fraction)
        return trimmed.applying(Self.viewportTransform(in: rect))
    }
}

/// Animatable renderer for the self-tracing CrossPaste clipboard glyph (`progress` in `0...1`).
public struct CrossPasteGlyphCanvas: View, Animatable {
    public var progress: CGFloat
    public var color: Color

    public var animatableData: CGFloat {
        get { progress }
        set { progress = newValue }
    }

    public init(progress: CGFloat, color: Color = .white) {
        self.progress = progress
        self.color = color
    }

    public var body: some View {
        GeometryReader { proxy in
            let side = min(proxy.size.width, proxy.size.height)
            let scale = side > 0 ? side / CrossPasteGlyphMetrics.viewport : 0
            let geometry = CrossPasteGlyphMetrics.geometry
            let clampedProgress = min(max(progress, 0), 1)
            let penAt = clampedProgress * geometry.totalLength
            let shoulderAlpha = min(
                max((penAt - geometry.shoulderAt) / CrossPasteGlyphMetrics.shoulderFadeLength, 0),
                1
            )

            ZStack {
                ForEach(Array(geometry.strokes.enumerated()), id: \.offset) { index, stroke in
                    let travelled = geometry.strokeStartOffsets[index]
                    let drawn = min(max(penAt - travelled, 0), stroke.length)
                    if drawn > 0, scale > 0 {
                        let fraction = stroke.length > 0 ? min(drawn / stroke.length, 1) : 1
                        let lineCap = drawn >= stroke.length ? stroke.lineCap : stroke.partialLineCap
                        CrossPasteGlyphPathShape(sourcePath: stroke.path, fraction: fraction)
                            .stroke(
                                color,
                                style: StrokeStyle(
                                    lineWidth: stroke.lineWidth * scale,
                                    lineCap: lineCap
                                )
                            )
                    }
                }

                if shoulderAlpha > 0, scale > 0 {
                    CrossPasteGlyphPathShape(sourcePath: geometry.shoulder, fraction: 1)
                        .fill(color.opacity(shoulderAlpha))
                }
            }
        }
        .accessibilityHidden(true)
    }
}

/// Brand-gradient CrossPaste logo tile whose glyph traces itself once each time the view appears,
/// matching Kotlin `AnimatedCrossPasteLogo` / `CrossPasteLogoView.desktop.kt`.
public struct AnimatedCrossPasteLogoView: View {
    public let size: CGFloat
    public let onDebugToggle: (() -> Void)?

    @Environment(\.crossPasteTheme) private var theme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var traceProgress: CGFloat = 0
    @State private var tapCount: Int = 0
    @State private var firstTapTime: Date?

    public init(size: CGFloat, onDebugToggle: (() -> Void)? = nil) {
        self.size = size
        self.onDebugToggle = onDebugToggle
    }

    public var body: some View {
        ZStack {
            RoundedRectangle(cornerRadius: size / 4, style: .continuous)
                .fill(theme.brandGradient)
            CrossPasteGlyphCanvas(progress: traceProgress, color: .white)
                .padding(size * 0.1)
        }
        .frame(width: size, height: size)
        .contentShape(RoundedRectangle(cornerRadius: size / 4, style: .continuous))
        .accessibilityLabel("CrossPaste Logo")
        .onAppear {
            if reduceMotion {
                traceProgress = 1
            } else {
                traceProgress = 0
                withAnimation(
                    .timingCurve(
                        0.4, 0.0, 0.2, 1.0,
                        duration: CrossPasteGlyphMetrics.traceDurationSeconds
                    )
                ) {
                    traceProgress = 1
                }
            }
        }
        .onTapGesture {
            guard let onDebugToggle else { return }
            let now = Date()
            if let first = firstTapTime, now.timeIntervalSince(first) <= 5.0 {
                tapCount += 1
            } else {
                firstTapTime = now
                tapCount = 1
            }
            if tapCount >= 5 {
                tapCount = 0
                firstTapTime = nil
                onDebugToggle()
            }
        }
    }
}
