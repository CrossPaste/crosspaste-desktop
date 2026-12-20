import AppKit
import CrossPasteFFI
import Foundation
import SwiftUI

/// Exact 1:1 geometry and placement constants ported from Kotlin `DesktopAppSize.kt` and
/// `BubbleWindow.kt` (`480 × 360` body, `12 pt` corner radius, `24 × 12` bottom tail).
public enum BubbleWindowMetrics {
    public static let bodyWidth: CGFloat = 480
    public static let bodyHeight: CGFloat = 360
    public static let cornerRadius: CGFloat = 12
    public static let tailWidth: CGFloat = 24
    public static let tailHeight: CGFloat = 12
    public static let windowSize = CGSize(width: bodyWidth, height: bodyHeight + tailHeight)
    /// Gap between the tip of the bubble tail and the top edge of the paste card strip (`4 dp`).
    public static let gapAboveCards: CGFloat = 4
    /// Inner margin inside the bubble body (`8 dp` in `BubbleWindow.kt`).
    public static let bodyContentPadding: CGFloat = 8
    /// Editor surface horizontal and top margins (`small2X = 12 dp`).
    public static let editorHorizontalPadding: CGFloat = 12
    public static let editorTopPadding: CGFloat = 12
    /// Bottom clearance inside the editor for the floating toolbar (`85 dp` in Kotlin).
    public static let editorBottomPadding: CGFloat = 85
    /// Rounded corner radius of the editor container (`mediumRoundedCornerShape = 16 dp`).
    public static let editorCornerRadius: CGFloat = 16
    /// Duration of one attention flash half-cycle (`ATTENTION_FLASH_MS = 90` in `BubbleWindow.kt`).
    public static let attentionFlashMs: UInt64 = 90
    /// Visible attention flash stroke width (`tiny4X = 2 dp`; drawn at 2× width under clip).
    public static let attentionFlashStrokeWidth: CGFloat = 2

    /// Exact port of Kotlin `bubblePositionX` (`BubbleWindow.kt` & `BubbleWindowPlacementTest.kt`).
    public static func bubblePositionX(
        searchX: CGFloat,
        searchWidth: CGFloat,
        bubbleWidth: CGFloat = bodyWidth,
        itemCenterX: CGFloat?
    ) -> CGFloat {
        CGFloat(
            CrossPasteFFI.bubblePositionX(
                searchX: Double(searchX),
                searchWidth: Double(searchWidth),
                bubbleWidth: Double(bubbleWidth),
                itemCenterX: itemCenterX.map(Double.init)
            )
        )
    }

    /// Computes horizontal fraction (`0.1...0.9`) of the tail tip within the bubble width so the
    /// tail stays pointed at the edited card even when the bubble clamps to a screen edge.
    public static func tailCenterFraction(
        searchX: CGFloat,
        bubbleX: CGFloat,
        bubbleWidth: CGFloat = bodyWidth,
        itemCenterX: CGFloat?
    ) -> CGFloat {
        CGFloat(
            CrossPasteFFI.bubbleTailCenterFraction(
                searchX: Double(searchX),
                bubbleX: Double(bubbleX),
                bubbleWidth: Double(bubbleWidth),
                itemCenterX: itemCenterX.map(Double.init)
            )
        )
    }

    /// Computes the bubble window's AppKit screen frame (bottom-left origin, Y pointing up) and
    /// tail center fraction anchored above `searchFrame`.
    ///
    /// In Kotlin (top-left origin):
    /// `bubbleBottom = searchTop + sideSearchTopBarHeight - gap`, i.e. 4 pt above the card strip.
    /// In AppKit (bottom-left origin):
    /// `bubbleMinY = searchFrame.maxY - SearchWindowMetrics.topBarHeight + gap`.
    public static func placement(
        searchFrame: NSRect,
        itemCenterX: CGFloat?,
        visibleScreenFrame: NSRect? = nil
    ) -> (frame: NSRect, tailCenterFraction: CGFloat) {
        let placed = CrossPasteFFI.bubblePlacementYUp(
            search: UiLayoutRect(
                x: Double(searchFrame.minX),
                y: Double(searchFrame.minY),
                width: Double(searchFrame.width),
                height: Double(searchFrame.height)
            ),
            itemCenterX: itemCenterX.map(Double.init),
            visibleScreen: visibleScreenFrame.map {
                UiLayoutRect(
                    x: Double($0.minX),
                    y: Double($0.minY),
                    width: Double($0.width),
                    height: Double($0.height)
                )
            }
        )
        let frame = NSRect(
            x: placed.rect.x,
            y: placed.rect.y,
            width: placed.rect.width,
            height: placed.rect.height
        )
        return (frame, CGFloat(placed.tailCenterFraction))
    }
}

/// Speech-bubble outline matching Kotlin `BubbleShape` (`BubbleWindow.kt`): rounded-rectangle body
/// with a downward-pointing triangular tail whose center is clamped inside the rounded corners.
public struct BubbleShape: Shape {
    public let cornerRadius: CGFloat
    public let tailWidth: CGFloat
    public let tailHeight: CGFloat
    public var tailCenterFraction: CGFloat

    public init(
        cornerRadius: CGFloat = BubbleWindowMetrics.cornerRadius,
        tailWidth: CGFloat = BubbleWindowMetrics.tailWidth,
        tailHeight: CGFloat = BubbleWindowMetrics.tailHeight,
        tailCenterFraction: CGFloat = 0.5
    ) {
        self.cornerRadius = cornerRadius
        self.tailWidth = tailWidth
        self.tailHeight = tailHeight
        self.tailCenterFraction = tailCenterFraction
    }

    public var animatableData: CGFloat {
        get { tailCenterFraction }
        set { tailCenterFraction = newValue }
    }

    public func path(in rect: CGRect) -> Path {
        let w = rect.width
        let h = rect.height
        let cr = min(cornerRadius, w / 2, max(0, (h - tailHeight) / 2))
        let bodyBottom = max(cr * 2, h - tailHeight)
        let halfTail = tailWidth / 2
        let cx = CGFloat(
            CrossPasteFFI.bubbleTailClampedCenterX(
                width: Double(w),
                cornerRadius: Double(cr),
                tailWidth: Double(tailWidth),
                tailCenterFraction: Double(tailCenterFraction)
            )
        )

        var path = Path()
        // Top-left to top-right
        path.move(to: CGPoint(x: rect.minX + cr, y: rect.minY))
        path.addLine(to: CGPoint(x: rect.maxX - cr, y: rect.minY))
        path.addArc(
            center: CGPoint(x: rect.maxX - cr, y: rect.minY + cr),
            radius: cr,
            startAngle: .degrees(-90),
            endAngle: .degrees(0),
            clockwise: false
        )
        // Right edge down to bottom-right corner
        path.addLine(to: CGPoint(x: rect.maxX, y: rect.minY + bodyBottom - cr))
        path.addArc(
            center: CGPoint(x: rect.maxX - cr, y: rect.minY + bodyBottom - cr),
            radius: cr,
            startAngle: .degrees(0),
            endAngle: .degrees(90),
            clockwise: false
        )
        // Bottom edge right of tail -> tail tip -> bottom edge left of tail
        path.addLine(to: CGPoint(x: rect.minX + cx + halfTail, y: rect.minY + bodyBottom))
        path.addLine(to: CGPoint(x: rect.minX + cx, y: rect.maxY))
        path.addLine(to: CGPoint(x: rect.minX + cx - halfTail, y: rect.minY + bodyBottom))
        path.addLine(to: CGPoint(x: rect.minX + cr, y: rect.minY + bodyBottom))
        // Bottom-left corner -> left edge -> top-left corner
        path.addArc(
            center: CGPoint(x: rect.minX + cr, y: rect.minY + bodyBottom - cr),
            radius: cr,
            startAngle: .degrees(90),
            endAngle: .degrees(180),
            clockwise: false
        )
        path.addLine(to: CGPoint(x: rect.minX, y: rect.minY + cr))
        path.addArc(
            center: CGPoint(x: rect.minX + cr, y: rect.minY + cr),
            radius: cr,
            startAngle: .degrees(180),
            endAngle: .degrees(270),
            clockwise: false
        )
        path.closeSubpath()
        return path
    }
}

/// Bounded 50-entry undo/redo history ported 1:1 from Kotlin `TextEditHistory.kt`.
public struct EditHistoryStack<State: Equatable>: Equatable {
    public static var defaultMaxSize: Int { 50 }

    private var entries: [State]
    private var index: Int
    public let maxSize: Int

    public init(initial: State, maxSize: Int = EditHistoryStack.defaultMaxSize) {
        self.entries = [initial]
        self.index = 0
        self.maxSize = max(1, maxSize)
    }

    public var current: State { entries[index] }
    public var canUndo: Bool { index > 0 }
    public var canRedo: Bool { index < entries.count - 1 }

    public mutating func push(_ next: State) {
        guard next != current else { return }
        let weights = [Int64](repeating: 0, count: entries.count)
        let plan = CrossPasteFFI.planEditHistoryPush(
            weights: weights,
            currentIndex: UInt32(index),
            nextWeight: 0,
            maxSize: UInt32(maxSize),
            maxTotalWeight: nil
        )
        var updated = Array(entries.prefix(Int(plan.truncateFrom)))
        updated.append(next)
        if plan.dropPrefix > 0 {
            updated.removeFirst(Int(plan.dropPrefix))
        }
        entries = updated
        index = Int(plan.newIndex)
    }

    @discardableResult
    public mutating func undo() -> State? {
        guard canUndo else { return nil }
        index -= 1
        return current
    }

    @discardableResult
    public mutating func redo() -> State? {
        guard canRedo else { return nil }
        index += 1
        return current
    }

    public mutating func clearRedo() {
        if index < entries.count - 1 {
            entries = Array(entries.prefix(index + 1))
        }
    }

    public mutating func reset(to state: State) {
        entries = [state]
        index = 0
    }
}

/// Contrast helper matching Kotlin `PasteHtmlEditContentView.kt` (`ColorAccessibility.isDarkColor`).
public enum BubbleColorAccessibility {
    public static func isDarkColor(argb: UInt32) -> Bool {
        CrossPasteFFI.isDarkSrgbLuma(argb: argb)
    }

    /// Resolves the HTML editor's effective background and default ink color.
    ///
    /// When the paste has no explicit HTML background (nil or transparent), uses
    /// `sectionCardBackground` (`#FFFFFF` in Light / `#1F1F1F` in Dark) so the editor region is
    /// clearly distinguished from the bubble window shell (`contentBackground`).
    public static func resolveHtmlEditorColors(
        htmlBackgroundArgb: Int32?,
        theme: CrossPasteTheme
    ) -> (backgroundArgb: UInt32, defaultTextArgb: UInt32) {
        let resolved = CrossPasteFFI.resolveHtmlEditorColors(
            htmlBackgroundArgb: htmlBackgroundArgb,
            fallbackBackgroundArgb: theme.palette.ui.sectionCardBackground,
            schemeBackgroundArgb: theme.palette.scheme.background,
            schemeOnBackgroundArgb: theme.palette.scheme.onBackground,
            isThemeDark: theme.isDark,
            compositeTranslucent: false,
            useWcagLuminance: false
        )
        return (resolved.backgroundArgb, resolved.defaultTextArgb)
    }
}
