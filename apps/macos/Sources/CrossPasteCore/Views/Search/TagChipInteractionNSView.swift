import AppKit
import SwiftUI

/// Native AppKit pointer and context-menu overlay for tag chips using AppKit's built-in
/// `NSClickGestureRecognizer` (single/double click) and `NSPressGestureRecognizer` (press-and-hold
/// drag reorder) — zero custom click/press timers:
/// - Single click toggles tag filtering (waits on AppKit's native double-click recognizer)
/// - Double click enters inline rename mode without toggling the filter
/// - Press-and-hold (>= 200 ms, tolerating cursor drift) drags to reorder without triggering tap
/// - Right-click / Ctrl-click opens the native context menu (Rename, 8-color swatches, Delete)
struct TagChipInteractionOverlay: NSViewRepresentable {
    let selectedColor: Int64
    let renameTitle: String
    let deleteTitle: String
    let onTap: () -> Void
    let onDoubleTap: () -> Void
    let onHoverChanged: (Bool) -> Void
    let onRename: () -> Void
    let onSelectColor: (Int64) -> Void
    let onDelete: () -> Void
    let onDragChanged: (CGFloat, Bool) -> Void
    let onDragEnded: () -> Void
    let onDragCancelled: () -> Void

    func makeNSView(context: Context) -> TagChipInteractionNSView {
        let view = TagChipInteractionNSView()
        update(view)
        return view
    }

    func updateNSView(_ nsView: TagChipInteractionNSView, context: Context) {
        update(nsView)
    }

    private func update(_ view: TagChipInteractionNSView) {
        view.selectedColor = selectedColor
        view.renameTitle = renameTitle
        view.deleteTitle = deleteTitle
        view.onTap = onTap
        view.onDoubleTap = onDoubleTap
        view.onHoverChanged = onHoverChanged
        view.onRename = onRename
        view.onSelectColor = onSelectColor
        view.onDelete = onDelete
        view.onDragChanged = onDragChanged
        view.onDragEnded = onDragEnded
        view.onDragCancelled = onDragCancelled
    }
}

private final class TagContextMenuTarget: NSObject {
    let onRename: () -> Void
    let onSelectColor: (Int64) -> Void
    let onDelete: () -> Void

    init(
        onRename: @escaping () -> Void,
        onSelectColor: @escaping (Int64) -> Void,
        onDelete: @escaping () -> Void
    ) {
        self.onRename = onRename
        self.onSelectColor = onSelectColor
        self.onDelete = onDelete
    }

    @objc func handleRename(_ sender: Any?) {
        onRename()
    }

    @objc func handleDelete(_ sender: Any?) {
        onDelete()
    }
}

private final class TagColorSwatchButton: NSControl {
    let colorValue: Int64
    let isSwatchSelected: Bool
    private let onSelect: (Int64) -> Void
    private var isHovered = false
    private var trackingAreaRef: NSTrackingArea?

    init(colorValue: Int64, isSelected: Bool, onSelect: @escaping (Int64) -> Void) {
        self.colorValue = colorValue
        self.isSwatchSelected = isSelected
        self.onSelect = onSelect
        super.init(frame: NSRect(x: 0, y: 0, width: 22, height: 22))
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        if let existing = trackingAreaRef {
            removeTrackingArea(existing)
        }
        let area = NSTrackingArea(
            rect: bounds,
            options: [.mouseEnteredAndExited, .activeAlways],
            owner: self,
            userInfo: nil
        )
        addTrackingArea(area)
        trackingAreaRef = area
    }

    override func mouseEntered(with event: NSEvent) {
        isHovered = true
        needsDisplay = true
    }

    override func mouseExited(with event: NSEvent) {
        isHovered = false
        needsDisplay = true
    }

    override func mouseDown(with event: NSEvent) {
        onSelect(colorValue)
    }

    override func draw(_ dirtyRect: NSRect) {
        super.draw(dirtyRect)
        let components = ColorFormatting.components(fromArgb: Int32(truncatingIfNeeded: colorValue))
        let fillColor = NSColor(
            srgbRed: components.red,
            green: components.green,
            blue: components.blue,
            alpha: components.alpha
        )

        if isSwatchSelected || isHovered {
            let ringRect = bounds.insetBy(dx: 1, dy: 1)
            let ringPath = NSBezierPath(ovalIn: ringRect)
            ringPath.lineWidth = isSwatchSelected ? 1.8 : 1.2
            let ringColor = isSwatchSelected
                ? NSColor.labelColor
                : NSColor.labelColor.withAlphaComponent(0.45)
            ringColor.setStroke()
            ringPath.stroke()
        }

        let dotRect = bounds.insetBy(dx: 3, dy: 3)
        let dotPath = NSBezierPath(ovalIn: dotRect)
        fillColor.setFill()
        dotPath.fill()
    }
}

/// `NSPressGestureRecognizer` subclass that tracks the latest window X coordinate during the
/// pre-recognition press wait so `.began` can apply the accumulated pointer drift immediately
/// instead of snapping on the next `mouseDragged` event.
private final class TrackingPressGestureRecognizer: NSPressGestureRecognizer {
    private(set) var latestWindowX: CGFloat?

    override func mouseDown(with event: NSEvent) {
        latestWindowX = event.locationInWindow.x
        super.mouseDown(with: event)
    }

    override func mouseDragged(with event: NSEvent) {
        latestWindowX = event.locationInWindow.x
        super.mouseDragged(with: event)
    }

    override func reset() {
        latestWindowX = nil
        super.reset()
    }
}

public final class TagChipInteractionNSView: NSView, NSGestureRecognizerDelegate {
    public var selectedColor: Int64 = 0
    public var renameTitle: String = "Rename"
    public var deleteTitle: String = "Delete"
    public var onTap: () -> Void = {}
    public var onDoubleTap: () -> Void = {}
    public var onHoverChanged: (Bool) -> Void = { _ in }
    public var onRename: () -> Void = {}
    public var onSelectColor: (Int64) -> Void = { _ in }
    public var onDelete: () -> Void = {}
    public var onDragChanged: (CGFloat, Bool) -> Void = { _, _ in }
    public var onDragEnded: () -> Void = {}
    public var onDragCancelled: () -> Void = {}

    public var minimumPressDuration: TimeInterval {
        get { longPressRecognizer.minimumPressDuration }
        set { longPressRecognizer.minimumPressDuration = newValue }
    }

    private let singleClickRecognizer = NSClickGestureRecognizer()
    private let doubleClickRecognizer = NSClickGestureRecognizer()
    private let longPressRecognizer = TrackingPressGestureRecognizer()
    private var trackingAreaRef: NSTrackingArea?
    private var lastPressWindowX: CGFloat?

    public override init(frame frameRect: NSRect) {
        super.init(frame: frameRect)
        configureGestureRecognizers()
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    private func configureGestureRecognizers() {
        singleClickRecognizer.target = self
        singleClickRecognizer.action = #selector(handleSingleClick(_:))
        singleClickRecognizer.numberOfClicksRequired = 1
        singleClickRecognizer.buttonMask = 0x1
        singleClickRecognizer.delegate = self

        doubleClickRecognizer.target = self
        doubleClickRecognizer.action = #selector(handleDoubleClick(_:))
        doubleClickRecognizer.numberOfClicksRequired = 2
        doubleClickRecognizer.buttonMask = 0x1
        doubleClickRecognizer.delegate = self

        longPressRecognizer.target = self
        longPressRecognizer.action = #selector(handleLongPress(_:))
        longPressRecognizer.minimumPressDuration = 0.2
        longPressRecognizer.allowableMovement = .greatestFiniteMagnitude
        longPressRecognizer.buttonMask = 0x1
        longPressRecognizer.delegate = self

        addGestureRecognizer(singleClickRecognizer)
        addGestureRecognizer(doubleClickRecognizer)
        addGestureRecognizer(longPressRecognizer)
    }

    public override func acceptsFirstMouse(for event: NSEvent?) -> Bool {
        true
    }

    public override func updateTrackingAreas() {
        super.updateTrackingAreas()
        if let existing = trackingAreaRef {
            removeTrackingArea(existing)
        }
        let area = NSTrackingArea(
            rect: bounds,
            options: [.mouseEnteredAndExited, .activeAlways, .inVisibleRect],
            owner: self,
            userInfo: nil
        )
        addTrackingArea(area)
        trackingAreaRef = area
    }

    public override func viewWillMove(toWindow newWindow: NSWindow?) {
        super.viewWillMove(toWindow: newWindow)
        if newWindow == nil {
            if lastPressWindowX != nil {
                lastPressWindowX = nil
                onDragCancelled()
            }
            onHoverChanged(false)
        }
    }

    public override func mouseEntered(with event: NSEvent) {
        onHoverChanged(true)
    }

    public override func mouseExited(with event: NSEvent) {
        onHoverChanged(false)
    }

    @objc private func handleSingleClick(_ recognizer: NSClickGestureRecognizer) {
        guard recognizer.state == .ended else { return }
        onTap()
    }

    @objc private func handleDoubleClick(_ recognizer: NSClickGestureRecognizer) {
        guard recognizer.state == .ended else { return }
        onDoubleTap()
    }

    @objc private func handleLongPress(_ recognizer: TrackingPressGestureRecognizer) {
        let pressLocationX = recognizer.location(in: nil).x
        switch recognizer.state {
        case .began:
            let currentX = recognizer.latestWindowX ?? pressLocationX
            lastPressWindowX = currentX
            onDragChanged(currentX - pressLocationX, true)
        case .changed:
            let currentX = recognizer.latestWindowX ?? pressLocationX
            let previousX = lastPressWindowX ?? currentX
            lastPressWindowX = currentX
            onDragChanged(currentX - previousX, false)
        case .ended:
            if lastPressWindowX != nil {
                lastPressWindowX = nil
                onDragEnded()
            }
        case .cancelled, .failed:
            if lastPressWindowX != nil {
                lastPressWindowX = nil
                onDragCancelled()
            }
        default:
            break
        }
    }

    // MARK: - NSGestureRecognizerDelegate

    public func gestureRecognizer(
        _ gestureRecognizer: NSGestureRecognizer,
        shouldAttemptToRecognizeWith event: NSEvent
    ) -> Bool {
        // Leave Control-click to AppKit's native context menu (`menu(for:)`).
        !event.modifierFlags.contains(.control)
    }

    public func gestureRecognizer(
        _ gestureRecognizer: NSGestureRecognizer,
        shouldRecognizeSimultaneouslyWith otherGestureRecognizer: NSGestureRecognizer
    ) -> Bool {
        false
    }

    public func gestureRecognizer(
        _ gestureRecognizer: NSGestureRecognizer,
        shouldRequireFailureOf otherGestureRecognizer: NSGestureRecognizer
    ) -> Bool {
        // Only single-click defers to double-click. Keeping `longPressRecognizer` out of the
        // failure-dependency graph allows a second press within the double-click window to begin
        // a long-press drag independently while cancelling double-click via mutual exclusion.
        gestureRecognizer === singleClickRecognizer && otherGestureRecognizer === doubleClickRecognizer
    }

    public override func menu(for event: NSEvent) -> NSMenu? {
        let menu = NSMenu()
        let target = TagContextMenuTarget(
            onRename: onRename,
            onSelectColor: onSelectColor,
            onDelete: onDelete
        )

        let renameItem = NSMenuItem(
            title: renameTitle,
            action: #selector(TagContextMenuTarget.handleRename(_:)),
            keyEquivalent: ""
        )
        renameItem.target = target
        renameItem.representedObject = target
        menu.addItem(renameItem)

        let paletteItem = NSMenuItem()
        paletteItem.view = makeColorPaletteView(menu: menu, target: target)
        menu.addItem(paletteItem)

        menu.addItem(.separator())

        let deleteItem = NSMenuItem(
            title: deleteTitle,
            action: #selector(TagContextMenuTarget.handleDelete(_:)),
            keyEquivalent: ""
        )
        deleteItem.target = target
        deleteItem.representedObject = target
        menu.addItem(deleteItem)

        return menu
    }

    private func makeColorPaletteView(menu: NSMenu, target: TagContextMenuTarget) -> NSView {
        let colors = SearchWindowMetrics.defaultTagColors
        let swatchSize: CGFloat = 22
        let spacing: CGFloat = 8
        let horizontalPadding: CGFloat = 14
        let verticalPadding: CGFloat = 6

        let width = horizontalPadding * 2
            + CGFloat(colors.count) * swatchSize
            + CGFloat(max(0, colors.count - 1)) * spacing
        let height = swatchSize + verticalPadding * 2
        let container = NSView(frame: NSRect(x: 0, y: 0, width: width, height: height))

        for (index, colorVal) in colors.enumerated() {
            let x = horizontalPadding + CGFloat(index) * (swatchSize + spacing)
            let swatch = TagColorSwatchButton(
                colorValue: colorVal,
                isSelected: colorVal == selectedColor
            ) { [weak menu] chosen in
                target.onSelectColor(chosen)
                menu?.cancelTracking()
            }
            swatch.frame = NSRect(x: x, y: verticalPadding, width: swatchSize, height: swatchSize)
            container.addSubview(swatch)
        }

        return container
    }
}
