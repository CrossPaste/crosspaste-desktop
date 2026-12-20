import CoreGraphics
import CrossPasteFFI
import Foundation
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
        let core = CrossPasteFFI.crosspasteGlyphGeometry(inViewport: false)
        let strokes = core.strokes.map { stroke in
            StrokeSpec(
                path: makePath(start: stroke.start, segments: stroke.segments, close: false),
                lineWidth: CGFloat(stroke.strokeWidth),
                lineCap: stroke.flatCapWhenComplete ? .butt : .round,
                length: CGFloat(stroke.length)
            )
        }
        let shoulder = makePath(
            start: core.shoulderStart,
            segments: core.shoulderSegments,
            close: true
        )
        return Geometry(
            strokes: strokes,
            strokeStartOffsets: core.strokeStartOffsets.map { CGFloat($0) },
            shoulder: shoulder,
            shoulderAt: CGFloat(core.shoulderAt),
            totalLength: CGFloat(core.totalLength)
        )
    }

    private static func makePath(
        start: UiGlyphPoint,
        segments: [UiGlyphSegment],
        close: Bool
    ) -> Path {
        var path = Path()
        path.move(to: CGPoint(x: start.x, y: start.y))
        for segment in segments {
            switch segment {
            case let .line(_, end, _):
                path.addLine(to: CGPoint(x: end.x, y: end.y))
            case let .cubic(_, control1, control2, end, _):
                path.addCurve(
                    to: CGPoint(x: end.x, y: end.y),
                    control1: CGPoint(x: control1.x, y: control1.y),
                    control2: CGPoint(x: control2.x, y: control2.y)
                )
            }
        }
        if close {
            path.closeSubpath()
        }
        return path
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
            let shoulderAlpha = CGFloat(
                CrossPasteFFI.glyphComputeShoulderAlpha(progress: Double(clampedProgress))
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
    @State private var tapCount: UInt8 = 0
    @State private var firstTapMs: UInt64?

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
            let nowMs = UInt64(max(0, ProcessInfo.processInfo.systemUptime * 1_000.0))
            let outcome = CrossPasteFFI.glyphRecordDebugTap(
                tapCount: tapCount,
                firstTapMs: firstTapMs,
                nowMs: nowMs
            )
            tapCount = outcome.tapCount
            firstTapMs = outcome.firstTapMs
            if outcome.triggered {
                onDebugToggle()
            }
        }
    }
}
