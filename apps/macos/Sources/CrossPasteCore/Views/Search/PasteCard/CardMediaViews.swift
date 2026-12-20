import AppKit
import CrossPasteFFI
import Foundation
import SwiftUI

// MARK: - Animated Image (GIF / Animated WebP) View

/// Native AppKit `NSImageView` wrapper with `animates = true` for smooth GIF/animated WebP playback.
public struct AnimatedImageView: NSViewRepresentable {
    public let path: String

    public init(path: String) {
        self.path = path
    }

    public func makeNSView(context: Context) -> NSImageView {
        let view = NSImageView()
        view.imageScaling = .scaleProportionallyDown
        view.imageAlignment = .alignCenter
        view.animates = true
        view.canDrawSubviewsIntoLayer = true
        view.wantsLayer = true
        view.layer?.masksToBounds = true
        return view
    }

    public func updateNSView(_ nsView: NSImageView, context: Context) {
        if context.coordinator.loadedPath != path {
            context.coordinator.loadedPath = path
            nsView.image = NSImage(contentsOfFile: path)
            nsView.animates = true
        }
    }

    public func makeCoordinator() -> Coordinator {
        Coordinator()
    }

    public final class Coordinator {
        var loadedPath: String?
    }
}

// MARK: - Card Interaction & Multi-File Drag Overlays

/// Non-publishing card-local reference box holding the laid-out `Text(displayTitle)` rect in
/// SwiftUI top-left card coordinates so `CardInteractionNSView` performs pixel-exact title click
/// and tooltip hit-testing without emitting `PreferenceKey` updates or mutating `@State`.
@MainActor
public final class CardTitleFrameBox {
    /// Title text frame in the card's SwiftUI top-left coordinate space (`.zero` when unavailable).
    public var swiftUIFrameInCard: CGRect = .zero

    public init() {}
}

/// Geometry parameters used by `CardInteractionNSView` to detect clicks and tooltips over the
/// card's title text lazily on pointer interaction without adding extra SwiftUI gesture views.
public struct CardTitleHitConfig: Equatable, Sendable {
    public let titleText: String
    public let titleHeight: CGFloat
    public let titleFontSize: CGFloat
    public let fontFamily: String?
    public let hasSubtitle: Bool
    public let isRightToLeft: Bool
    public let leadingPadding: CGFloat
    public let maxTitleWidthRatio: CGFloat

    public init(
        titleText: String,
        titleHeight: CGFloat,
        titleFontSize: CGFloat,
        fontFamily: String?,
        hasSubtitle: Bool,
        isRightToLeft: Bool,
        leadingPadding: CGFloat = 16,
        maxTitleWidthRatio: CGFloat = 0.55
    ) {
        self.titleText = titleText
        self.titleHeight = titleHeight
        self.titleFontSize = titleFontSize
        self.fontFamily = fontFamily
        self.hasSubtitle = hasSubtitle
        self.isRightToLeft = isRightToLeft
        self.leadingPadding = leadingPadding
        self.maxTitleWidthRatio = maxTitleWidthRatio
    }
}

/// Native AppKit interaction layer for `PasteCardRowView`: selects immediately on `mouseDown`
/// (matching Kotlin `SidePasteItemView`'s `onPress`), triggers double-click paste using AppKit's
/// native `NSEvent.clickCount == 2` paired with this view's first click, starts threshold
/// `NSDraggingSource` sessions for all single/multi-item card types, handles title-tap inline
/// rename, and builds the card's native `NSMenu` lazily on right-click (`menu(for:)`).
public struct CardInteractionOverlay: NSViewRepresentable {
    public let isSelected: Bool
    public let isEditingTitle: Bool
    public let titleHitConfig: CardTitleHitConfig?
    public let titleFrameBox: CardTitleFrameBox?
    public let onSelect: () -> Void
    public let onSelectWithShift: ((Bool) -> Void)?
    public let onDoubleTap: () -> Void
    public let onTitleTap: (() -> Void)?
    public let makeDraggingItems: (NSPoint) -> [NSDraggingItem]
    public let makeContextMenu: (() -> NSMenu?)?

    public init(
        isSelected: Bool,
        isEditingTitle: Bool,
        titleHitConfig: CardTitleHitConfig? = nil,
        titleFrameBox: CardTitleFrameBox? = nil,
        onSelect: @escaping () -> Void = {},
        onSelectWithShift: ((Bool) -> Void)? = nil,
        onDoubleTap: @escaping () -> Void,
        onTitleTap: (() -> Void)? = nil,
        makeDraggingItems: @escaping (NSPoint) -> [NSDraggingItem],
        makeContextMenu: (() -> NSMenu?)? = nil
    ) {
        self.isSelected = isSelected
        self.isEditingTitle = isEditingTitle
        self.titleHitConfig = titleHitConfig
        self.titleFrameBox = titleFrameBox
        self.onSelect = onSelect
        self.onSelectWithShift = onSelectWithShift
        self.onDoubleTap = onDoubleTap
        self.onTitleTap = onTitleTap
        self.makeDraggingItems = makeDraggingItems
        self.makeContextMenu = makeContextMenu
    }

    public func makeNSView(context: Context) -> CardInteractionNSView {
        let view = CardInteractionNSView()
        view.isEditingTitle = isEditingTitle
        view.titleHitConfig = titleHitConfig
        view.titleFrameBox = titleFrameBox
        view.onSelect = onSelect
        view.onSelectWithShift = onSelectWithShift
        view.onDoubleTap = onDoubleTap
        view.onTitleTap = onTitleTap
        view.makeDraggingItems = makeDraggingItems
        view.makeContextMenu = makeContextMenu
        return view
    }

    public func updateNSView(_ nsView: CardInteractionNSView, context: Context) {
        if !isSelected {
            nsView.resetDoubleClickState()
        }
        nsView.isEditingTitle = isEditingTitle
        nsView.titleHitConfig = titleHitConfig
        nsView.titleFrameBox = titleFrameBox
        nsView.onSelect = onSelect
        nsView.onSelectWithShift = onSelectWithShift
        nsView.onDoubleTap = onDoubleTap
        nsView.onTitleTap = onTitleTap
        nsView.makeDraggingItems = makeDraggingItems
        nsView.makeContextMenu = makeContextMenu
    }

    public static func dismantleNSView(_ nsView: CardInteractionNSView, coordinator: ()) {
        nsView.onSelect = nil
        nsView.onSelectWithShift = nil
        nsView.onDoubleTap = nil
        nsView.onTitleTap = nil
        nsView.makeDraggingItems = nil
        nsView.makeContextMenu = nil
        nsView.titleFrameBox = nil
    }
}

public final class CardInteractionNSView: NSView, NSDraggingSource, NSViewToolTipOwner {
    public var isEditingTitle: Bool = false {
        didSet {
            if isEditingTitle != oldValue {
                if isEditingTitle {
                    resetDoubleClickState()
                }
                updateTitleTooltipTagIfNeeded()
            }
        }
    }
    public var titleHitConfig: CardTitleHitConfig? {
        didSet {
            if titleHitConfig != oldValue {
                updateTitleTooltipTagIfNeeded()
            }
        }
    }
    public var titleFrameBox: CardTitleFrameBox?
    public var onSelect: (() -> Void)?
    public var onSelectWithShift: ((Bool) -> Void)?
    public var onDoubleTap: (() -> Void)?
    public var onTitleTap: (() -> Void)?
    public var makeDraggingItems: ((NSPoint) -> [NSDraggingItem])?
    public var makeContextMenu: (() -> NSMenu?)?

    private var mouseDownEvent: NSEvent?
    private var mouseDownPoint: NSPoint = .zero
    private var mouseDownInTitle = false
    private var didStartDrag = false
    private var titleToolTipTag: NSView.ToolTipTag?
    private var lastToolTipBounds: NSRect = .zero
    /// Timestamp of this view's most recent `clickCount == 1` `mouseDown` event. Pairing
    /// `clickCount == 2` against this `mouseDown` timestamp guarantees the first click landed on
    /// this card within AppKit's double-click window without being affected by `mouseUp` hold time.
    private var firstClickDownTimestamp: TimeInterval?
    private var pendingDoubleTap = false

    public override func acceptsFirstMouse(for event: NSEvent?) -> Bool {
        true
    }

    public override func setFrameSize(_ newSize: NSSize) {
        super.setFrameSize(newSize)
        updateTitleTooltipTagIfNeeded()
    }

    public func resetDoubleClickState() {
        firstClickDownTimestamp = nil
        pendingDoubleTap = false
    }

    public override func menu(for event: NSEvent) -> NSMenu? {
        makeContextMenu?() ?? super.menu(for: event)
    }

    public func view(
        _ view: NSView,
        stringForToolTip tag: NSView.ToolTipTag,
        point: NSPoint,
        userData data: UnsafeMutableRawPointer?
    ) -> String {
        guard !isEditingTitle,
              let config = titleHitConfig,
              !config.titleText.isEmpty,
              titleHitRect(for: config).contains(point)
        else {
            return ""
        }
        return config.titleText
    }

    private func updateTitleTooltipTagIfNeeded() {
        let shouldHaveTag = !isEditingTitle && titleHitConfig != nil && bounds.width > 0 && bounds.height > 0
        if !shouldHaveTag {
            if let existing = titleToolTipTag {
                removeToolTip(existing)
                titleToolTipTag = nil
                lastToolTipBounds = .zero
            }
            return
        }
        guard titleToolTipTag == nil || lastToolTipBounds != bounds else { return }
        if let existing = titleToolTipTag {
            removeToolTip(existing)
        }
        titleToolTipTag = addToolTip(bounds, owner: self, userData: nil)
        lastToolTipBounds = bounds
    }

    private func titleHitRect(for config: CardTitleHitConfig) -> NSRect {
        // Prefer the exact SwiftUI laid-out `Text(displayTitle)` rect in card-local coordinates
        // (converted from top-left SwiftUI space to AppKit bottom-left bounds) so long titles with
        // default or narrow source icons remain fully clickable and tooltip-active in both LTR & RTL.
        if let laidOut = titleFrameBox?.swiftUIFrameInCard,
           laidOut.width > 0,
           laidOut.height > 0,
           bounds.height > 0
        {
            let appKitRect = NSRect(
                x: laidOut.minX,
                y: bounds.height - laidOut.maxY,
                width: laidOut.width,
                height: laidOut.height
            )
            return appKitRect.intersection(bounds)
        }

        let headerHeight = min(bounds.height, max(1, config.titleHeight))
        let headerBottomY = bounds.height - headerHeight
        let font = CrossPasteFontResolver.nsFont(
            familyName: config.fontFamily,
            size: config.titleFontSize,
            weight: .medium
        )
        let measured = (config.titleText as NSString).size(withAttributes: [.font: font])
        let maxTextWidth = max(24, bounds.width * config.maxTitleWidthRatio)
        let hitWidth = min(maxTextWidth, max(24, ceil(measured.width) + 6))
        let lineHeight = max(ceil(measured.height) + 4, config.titleFontSize * 1.35)

        let titleMinY: CGFloat
        if config.hasSubtitle {
            // Two-line header VStack centered inside `headerHeight`: title sits in the upper band.
            titleMinY = max(headerBottomY, bounds.height - headerHeight * 0.56)
        } else {
            titleMinY = headerBottomY + max(0, (headerHeight - lineHeight) * 0.5)
        }
        let titleHeight = min(bounds.height - titleMinY, max(lineHeight, headerHeight * 0.48))

        let originX: CGFloat
        if config.isRightToLeft {
            originX = max(0, bounds.width - config.leadingPadding - hitWidth)
        } else {
            originX = config.leadingPadding
        }
        return NSRect(x: originX, y: titleMinY, width: hitWidth, height: titleHeight)
    }

    public override func mouseDown(with event: NSEvent) {
        mouseDownEvent = event
        mouseDownPoint = convert(event.locationInWindow, from: nil)
        didStartDrag = false
        mouseDownInTitle = !isEditingTitle
            && onTitleTap != nil
            && titleHitConfig.map { titleHitRect(for: $0).contains(mouseDownPoint) } == true

        // Read Shift directly off the press event (1:1 with Kotlin SidePasteItemView):
        // selects/toggles immediately on press with 0 ms latency and suppresses double-tap while Shift is held.
        let isShiftPressed = event.modifierFlags.contains(.shift)
        if let onSelectWithShift {
            onSelectWithShift(isShiftPressed)
        } else {
            onSelect?()
        }

        guard !isEditingTitle, !isShiftPressed else {
            mouseDownInTitle = false
            resetDoubleClickState()
            return
        }

        if mouseDownInTitle {
            // Clicking the title text starts inline title editing on mouseUp without pairing as a double-click paste.
            resetDoubleClickState()
            return
        }

        if event.clickCount == 1 {
            firstClickDownTimestamp = event.timestamp
            pendingDoubleTap = false
        } else if event.clickCount == 2 {
            if let firstDown = firstClickDownTimestamp,
               event.timestamp >= firstDown,
               event.timestamp - firstDown <= NSEvent.doubleClickInterval
            {
                pendingDoubleTap = true
            } else {
                pendingDoubleTap = false
            }
            firstClickDownTimestamp = nil
        } else {
            resetDoubleClickState()
        }
    }

    public override func mouseDragged(with event: NSEvent) {
        guard !didStartDrag, let startEvent = mouseDownEvent else {
            return
        }
        let current = convert(event.locationInWindow, from: nil)
        guard hypot(current.x - mouseDownPoint.x, current.y - mouseDownPoint.y) >= 5 else {
            return
        }

        let draggingItems = makeDraggingItems?(current) ?? []
        guard !draggingItems.isEmpty else {
            return
        }

        didStartDrag = true
        mouseDownInTitle = false
        resetDoubleClickState()
        beginDraggingSession(with: draggingItems, event: startEvent, source: self)
    }

    public override func mouseUp(with event: NSEvent) {
        let wasDragging = didStartDrag
        let upPoint = convert(event.locationInWindow, from: nil)
        let shouldEditTitle = mouseDownInTitle
            && !wasDragging
            && !isEditingTitle
            && !event.modifierFlags.contains(.shift)
            && titleHitConfig.map { titleHitRect(for: $0).contains(upPoint) } == true
        let shouldDoubleTap = pendingDoubleTap
            && !wasDragging
            && !shouldEditTitle
            && !isEditingTitle
            && !event.modifierFlags.contains(.shift)
            && bounds.contains(upPoint)

        mouseDownEvent = nil
        mouseDownInTitle = false
        didStartDrag = false
        pendingDoubleTap = false

        if shouldEditTitle {
            onTitleTap?()
        } else if shouldDoubleTap {
            onDoubleTap?()
        }
    }

    public func draggingSession(
        _ session: NSDraggingSession,
        sourceOperationMaskFor context: NSDraggingContext
    ) -> NSDragOperation {
        .copy
    }
}

/// AppKit dragging source overlay used for multi-file/multi-image card content areas so a single
/// drag gesture delivers every file `NSURL` as an individual `NSDraggingItem` without swallowing
/// single-click selection or double-click quick paste.
public struct MultiFileDragOverlay: NSViewRepresentable {
    public let resolveFileURLs: () -> [URL]
    public let onSelect: () -> Void
    public let onDoubleTap: () -> Void

    public init(
        resolveFileURLs: @escaping () -> [URL],
        onSelect: @escaping () -> Void,
        onDoubleTap: @escaping () -> Void
    ) {
        self.resolveFileURLs = resolveFileURLs
        self.onSelect = onSelect
        self.onDoubleTap = onDoubleTap
    }

    public func makeNSView(context: Context) -> MultiFileDragNSView {
        let view = MultiFileDragNSView()
        view.resolveFileURLs = resolveFileURLs
        view.onSelect = onSelect
        view.onDoubleTap = onDoubleTap
        return view
    }

    public func updateNSView(_ nsView: MultiFileDragNSView, context: Context) {
        nsView.resolveFileURLs = resolveFileURLs
        nsView.onSelect = onSelect
        nsView.onDoubleTap = onDoubleTap
    }
}

public final class MultiFileDragNSView: NSView, NSDraggingSource {
    public var resolveFileURLs: (() -> [URL])?
    public var onSelect: (() -> Void)?
    public var onDoubleTap: (() -> Void)?
    private var mouseDownEvent: NSEvent?
    private var mouseDownPoint: NSPoint = .zero
    private var didStartDrag = false

    public override func mouseDown(with event: NSEvent) {
        mouseDownEvent = event
        mouseDownPoint = convert(event.locationInWindow, from: nil)
        didStartDrag = false
    }

    public override func mouseDragged(with event: NSEvent) {
        guard !didStartDrag, let startEvent = mouseDownEvent else {
            return
        }
        let current = convert(event.locationInWindow, from: nil)
        let dx = current.x - mouseDownPoint.x
        let dy = current.y - mouseDownPoint.y
        guard hypot(dx, dy) >= 5 else {
            return
        }

        let urls = resolveFileURLs?() ?? []
        guard urls.count > 1 else {
            return
        }

        didStartDrag = true
        let icon = NSWorkspace.shared.icon(forFile: urls[0].path)
        icon.size = NSSize(width: 48, height: 48)
        let draggingItems: [NSDraggingItem] = urls.enumerated().map { idx, url in
            let item = NSDraggingItem(pasteboardWriter: url as NSURL)
            let frame = NSRect(
                x: current.x - 24 + CGFloat(min(idx, 3) * 4),
                y: current.y - 24 - CGFloat(min(idx, 3) * 4),
                width: 48,
                height: 48
            )
            item.setDraggingFrame(frame, contents: icon)
            return item
        }
        beginDraggingSession(with: draggingItems, event: startEvent, source: self)
    }

    public override func mouseUp(with event: NSEvent) {
        let wasDragging = didStartDrag
        mouseDownEvent = nil
        didStartDrag = false
        guard !wasDragging else { return }

        onSelect?()
        if event.clickCount >= 2 {
            onDoubleTap?()
        }
    }

    public func draggingSession(
        _ session: NSDraggingSession,
        sourceOperationMaskFor context: NSDraggingContext
    ) -> NSDragOperation {
        .copy
    }
}
