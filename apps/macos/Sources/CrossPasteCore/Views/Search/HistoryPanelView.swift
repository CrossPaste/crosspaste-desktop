import AppKit
import CrossPasteFFI
import SwiftUI

/// Single-line AppKit text field for inline tag creation and renaming, matching Kotlin
/// `EditableTagChip` (`BasicTextField`) with auto-focus, select-all, IME safety, Enter/focus-loss
/// submit, and Escape cancellation.
private struct InlineTagTextField: NSViewRepresentable {
    @Binding var text: String
    let textColor: NSColor
    let cursorColor: NSColor
    let onSubmit: (String) -> Void
    let onCancel: () -> Void

    @Environment(\.crossPasteFontFamily) private var fontFamily

    func makeCoordinator() -> Coordinator {
        Coordinator(parent: self)
    }

    func makeNSView(context: Context) -> NSTextField {
        let field = NSTextField()
        field.isBordered = false
        field.isBezeled = false
        field.drawsBackground = false
        field.focusRingType = .none
        field.font = CrossPasteFontResolver.nsFont(familyName: fontFamily, size: 12, weight: .semibold)
        field.textColor = textColor
        field.usesSingleLineMode = true
        field.lineBreakMode = .byClipping
        field.cell?.isScrollable = true
        field.cell?.wraps = false
        field.delegate = context.coordinator
        field.stringValue = text
        return field
    }

    func updateNSView(_ nsView: NSTextField, context: Context) {
        context.coordinator.parent = self
        let desiredFont = CrossPasteFontResolver.nsFont(familyName: fontFamily, size: 12, weight: .semibold)
        if nsView.font != desiredFont {
            nsView.font = desiredFont
        }
        if nsView.textColor != textColor {
            nsView.textColor = textColor
        }
        if let editor = nsView.currentEditor() as? NSTextView,
           editor.insertionPointColor != cursorColor
        {
            editor.insertionPointColor = cursorColor
        }
        let isComposing = (nsView.currentEditor() as? NSTextView)?.hasMarkedText() ?? false
        if !isComposing && nsView.stringValue != text {
            nsView.stringValue = text
        }
        if !context.coordinator.didAutoFocus {
            context.coordinator.didAutoFocus = true
            DispatchQueue.main.async {
                guard let window = nsView.window else { return }
                window.makeFirstResponder(nsView)
                if let editor = nsView.currentEditor() as? NSTextView {
                    editor.insertionPointColor = cursorColor
                    editor.selectAll(nil)
                }
            }
        }
    }

    final class Coordinator: NSObject, NSTextFieldDelegate {
        var parent: InlineTagTextField
        var didAutoFocus = false
        private var finished = false

        init(parent: InlineTagTextField) {
            self.parent = parent
        }

        func controlTextDidChange(_ obj: Notification) {
            guard let field = obj.object as? NSTextField else { return }
            parent.text = field.stringValue
        }

        func controlTextDidEndEditing(_ obj: Notification) {
            guard !finished else { return }
            finished = true
            let finalText = (obj.object as? NSTextField)?.stringValue ?? parent.text
            parent.text = finalText
            if finalText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                parent.onCancel()
            } else {
                parent.onSubmit(finalText)
            }
        }

        func control(
            _ control: NSControl,
            textView: NSTextView,
            doCommandBy commandSelector: Selector
        ) -> Bool {
            if textView.hasMarkedText() {
                return false
            }
            if commandSelector == #selector(NSResponder.insertNewline(_:))
                || commandSelector == #selector(NSResponder.insertLineBreak(_:))
            {
                guard !finished else { return true }
                finished = true
                let finalText = textView.string
                parent.text = finalText
                parent.onSubmit(finalText)
                return true
            }
            if commandSelector == #selector(NSResponder.cancelOperation(_:)) {
                guard !finished else { return true }
                finished = true
                parent.onCancel()
                return true
            }
            return false
        }
    }
}

/// Inline editable pill chip matching Kotlin `EditableTagChip.kt` (opaque surface-flattened tint,
/// emphasized accent border + 1pt bottom lip, and themed close button).
private struct EditableTagChipView: View {
    let color: Int64
    let onSubmit: (String) -> Void
    let onCancel: () -> Void

    @Environment(\.crossPasteTheme) private var theme
    @State private var text: String

    init(
        initialName: String,
        color: Int64,
        onSubmit: @escaping (String) -> Void,
        onCancel: @escaping () -> Void
    ) {
        self.color = color
        self.onSubmit = onSubmit
        self.onCancel = onCancel
        self._text = State(initialValue: initialName)
    }

    var body: some View {
        let palette = TagChipPalette.resolve(tagColor: color, theme: theme)
        let contentNSColor = NSColor(argb: palette.contentArgb)

        HStack(spacing: 6) {
            Circle()
                .fill(palette.accent)
                .frame(width: 8, height: 8)

            ZStack(alignment: .leading) {
                Text(text.isEmpty ? " " : text)
                    .font(theme.font(size: 12, weight: .semibold))
                    .lineLimit(1)
                    .padding(.trailing, 6)
                    .opacity(0)
                    .accessibilityHidden(true)

                InlineTagTextField(
                    text: $text,
                    textColor: contentNSColor,
                    cursorColor: contentNSColor,
                    onSubmit: onSubmit,
                    onCancel: onCancel
                )
            }
            .frame(minWidth: 24, maxWidth: 160, alignment: .leading)
            .frame(height: 18)

            Button {
                onSubmit(text)
            } label: {
                CrossPasteIconView(.close, size: 14)
                    .foregroundStyle(palette.closeIcon)
                    .frame(width: 16, height: 16)
                    .contentShape(Circle())
            }
            .buttonStyle(.plain)
            .help("Done")
        }
        .padding(.leading, 12)
        .padding(.trailing, 8)
        .frame(height: SearchWindowMetrics.tagChipHeight)
        .background {
            ZStack {
                Capsule()
                    .fill(palette.accent)
                    .offset(y: TagChipEdge.selected.lipDepth)
                Capsule()
                    .fill(palette.container)
            }
        }
        .overlay(
            Capsule()
                .strokeBorder(palette.accent, lineWidth: TagChipEdge.selected.borderWidth)
        )
    }
}

/// Clickable keyboard-cap button matching Kotlin `KeyboardView.kt` (`surfaceContainerHighest` fill,
/// `1pt outlineVariant` border, `onSurface` bold monospaced label).
private struct QuickPasteKeycapButton: View {
    let label: String
    let isMonospace: Bool
    let action: () -> Void

    @Environment(\.crossPasteTheme) private var theme
    @State private var isHovered = false

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: 8, style: .continuous)
        Button(action: action) {
            Text(label)
                .font(
                    isMonospace
                        ? .system(size: 13, weight: .bold, design: .monospaced)
                        : theme.font(size: 13, weight: .bold)
                )
                .foregroundStyle(theme.onSurface)
                .padding(.horizontal, 10)
                .padding(.vertical, 5)
                .background(
                    shape.fill(theme.surfaceContainerHighest)
                        .overlay(
                            shape.fill(isHovered ? theme.onSurface.opacity(0.06) : Color.clear)
                        )
                )
                .clipShape(shape)
                .overlay(
                    shape.strokeBorder(theme.outlineVariant, lineWidth: 1)
                )
        }
        .buttonStyle(.plain)
        .onHover { hovering in
            isHovered = hovering
        }
        .help("Paste selected item")
    }
}

/// Top-bar icon button matching Kotlin `GeneralIconButton` (`transparent` idle container,
/// `primary` icon tint, subtle rounded hover highlight).
private struct TopBarIconButton: View {
    let icon: CrossPasteIcon
    let iconSize: CGFloat
    let buttonSize: CGFloat
    let helpText: String
    let isKeyboardHighlighted: Bool
    let action: () -> Void

    @Environment(\.crossPasteTheme) private var theme
    @State private var isHovered = false

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: 6, style: .continuous)
        Button(action: action) {
            CrossPasteIconView(icon, size: iconSize)
                .foregroundStyle(theme.primary)
                .frame(width: buttonSize, height: buttonSize)
                .background(
                    shape.fill(isHovered ? theme.onSurface.opacity(0.08) : Color.clear)
                )
                .contentShape(shape)
        }
        .buttonStyle(.plain)
        .keyboardHighlightRing(visible: isKeyboardHighlighted, outset: 0, cornerRadius: 6)
        .onHover { hovering in
            isHovered = hovering
        }
        .help(helpText)
    }
}

/// Trailing `+` button in the tag bar, matching Kotlin `AddTagChip` (`AssistChip` with transparent
/// container, no border, `32pt` capsule height, and `primary` add icon).
private struct AddTagChipButton: View {
    let isHighlighted: Bool
    let action: () -> Void

    @Environment(\.crossPasteTheme) private var theme
    @State private var isHovered = false

    var body: some View {
        Button(action: action) {
            CrossPasteIconView(.add, size: 16)
                .foregroundStyle(theme.primary)
                .padding(.horizontal, 12)
                .frame(minWidth: SearchWindowMetrics.tagAddChipMinWidth)
                .frame(height: SearchWindowMetrics.tagChipHeight)
                .background(
                    Capsule()
                        .fill(isHovered ? theme.onSurface.opacity(0.08) : Color.clear)
                )
                .contentShape(Capsule())
        }
        .buttonStyle(.plain)
        .keyboardHighlightRing(visible: isHighlighted)
        .onHover { hovering in
            isHovered = hovering
        }
        .help("New tag")
    }
}

/// Read-only tag pill chip matching Kotlin `TagChip` (`EditableTagChip.kt`) with opaque pastel
/// tint, rest/hover/selected border + 1pt bottom lip, hover highlight, and drag lift styling.
private struct TagChipPillView: View {
    let tag: PasteTagViewModel
    let isSelected: Bool
    let isHighlighted: Bool
    let isDragging: Bool
    let dragOffsetX: CGFloat
    let renameTitle: String
    let deleteTitle: String
    let onTap: () -> Void
    let onDoubleTap: () -> Void
    let onRename: () -> Void
    let onSelectColor: (Int64) -> Void
    let onDelete: () -> Void
    let onDragChanged: (CGFloat, Bool) -> Void
    let onDragEnded: () -> Void
    let onDragCancelled: () -> Void

    @Environment(\.crossPasteTheme) private var theme
    @State private var isHovered = false

    var body: some View {
        let palette = TagChipPalette.resolve(tagColor: tag.color, theme: theme)
        let edge: TagChipEdge = isSelected ? .selected : (isHovered ? .hovered : .rest)
        let fillColor: Color = isDragging
            ? theme.surfaceContainerHighest
            : (isSelected ? palette.selectedContainer : palette.container)

        HStack(spacing: 6) {
            Circle()
                .fill(palette.accent)
                .frame(width: 8, height: 8)
            Text(tag.name)
                .font(theme.font(size: 12, weight: .semibold))
                .foregroundStyle(palette.content)
                .lineLimit(1)
        }
        .padding(.horizontal, 12)
        .frame(height: SearchWindowMetrics.tagChipHeight)
        .background {
            ZStack {
                if edge.lipDepth > 0 && !isDragging {
                    Capsule()
                        .fill(palette.accent)
                        .offset(y: edge.lipDepth)
                }
                Capsule()
                    .fill(fillColor)
            }
        }
        .overlay(
            Capsule()
                .strokeBorder(palette.borderColor(for: edge), lineWidth: edge.borderWidth)
        )
        .keyboardHighlightRing(visible: isHighlighted)
        .scaleEffect(isDragging ? 1.05 : 1.0)
        .shadow(color: .black.opacity(isDragging ? 0.22 : 0), radius: isDragging ? 4 : 0, y: 2)
        .offset(x: isDragging ? dragOffsetX : 0)
        .zIndex(isDragging ? 10 : 0)
        .background(
            GeometryReader { geo in
                Color.clear.preference(
                    key: TagChipFramePreferenceKey.self,
                    value: [tag.id: geo.frame(in: .named("TagBarSpace"))]
                )
            }
        )
        .contentShape(Capsule())
        .overlay {
            TagChipInteractionOverlay(
                selectedColor: tag.color,
                renameTitle: renameTitle,
                deleteTitle: deleteTitle,
                onTap: onTap,
                onDoubleTap: onDoubleTap,
                onHoverChanged: { hovering in
                    withAnimation(.easeInOut(duration: 0.12)) {
                        isHovered = hovering
                    }
                },
                onRename: onRename,
                onSelectColor: onSelectColor,
                onDelete: onDelete,
                onDragChanged: onDragChanged,
                onDragEnded: onDragEnded,
                onDragCancelled: onDragCancelled
            )
        }
    }
}

/// Native AppKit pointer and context-menu overlay for tag chips using AppKit's built-in
/// `NSClickGestureRecognizer` (single/double click) and `NSPressGestureRecognizer` (press-and-hold
/// drag reorder) — zero custom click/press timers:
/// - Single click toggles tag filtering (waits on AppKit's native double-click recognizer)
/// - Double click enters inline rename mode without toggling the filter
/// - Press-and-hold (>= 200 ms, tolerating cursor drift) drags to reorder without triggering tap
/// - Right-click / Ctrl-click opens the native context menu (Rename, 8-color swatches, Delete)
private struct TagChipInteractionOverlay: NSViewRepresentable {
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

private struct TagChipFramePreferenceKey: PreferenceKey {
    static var defaultValue: [Int64: CGRect] = [:]
    static func reduce(value: inout [Int64: CGRect], nextValue: () -> [Int64: CGRect]) {
        value.merge(nextValue(), uniquingKeysWith: { _, new in new })
    }
}

private struct SearchFieldFramePreferenceKey: PreferenceKey {
    static var defaultValue: CGRect = .zero
    static func reduce(value: inout CGRect, nextValue: () -> CGRect) {
        let next = nextValue()
        if next != .zero {
            value = next
        }
    }
}

/// Isolated leaf overlay for the floating 36×36 "Back to start" button (`ToStartView.kt`) so
/// toggling visibility or hover never invalidates `HistoryPanelView`.
private struct ToStartButtonOverlay: View {
    @ObservedObject var state: ToStartVisibilityState
    let theme: CrossPasteTheme
    let helpText: String
    let onTap: () -> Void

    @State private var isHovered: Bool = false

    var body: some View {
        if state.isVisible {
            Button(action: onTap) {
                CrossPasteIconView(.arrowLeftAlt, size: 18)
                    .foregroundStyle(theme.primary.opacity(isHovered ? 1.0 : 0.5))
                    .frame(width: 36, height: 36)
                    .background(theme.surfaceContainerHighest.opacity(isHovered ? 1.0 : 0.5))
                    .clipShape(Circle())
                    .shadow(color: .black.opacity(0.18), radius: 4, y: 2)
            }
            .buttonStyle(.plain)
            .onHover { hovering in
                if isHovered != hovering {
                    isHovered = hovering
                }
            }
            .help(helpText)
            .padding(.trailing, 32)
            .padding(.bottom, 32 + SearchWindowMetrics.padding)
            .transition(.opacity)
        }
    }
}

/// Transparent full-window modal barrier over the Search Window while the Bubble Editor is open,
/// swallowing clicks/scrolls and triggering the bubble's attention flash (1:1 with Kotlin `BubbleModalBarrier`).
private struct BubbleModalBarrierView: NSViewRepresentable {
    let onPress: () -> Void

    func makeNSView(context: Context) -> BarrierNSView {
        let view = BarrierNSView()
        view.onPress = onPress
        return view
    }

    func updateNSView(_ nsView: BarrierNSView, context: Context) {
        nsView.onPress = onPress
    }

    final class BarrierNSView: NSView {
        var onPress: (() -> Void)?

        override func hitTest(_ point: NSPoint) -> NSView? {
            bounds.contains(point) ? self : nil
        }

        override func mouseDown(with event: NSEvent) {
            onPress?()
        }

        override func rightMouseDown(with event: NSEvent) {
            onPress?()
        }

        override func otherMouseDown(with event: NSEvent) {
            onPress?()
        }

        override func scrollWheel(with event: NSEvent) {
            // Swallow scroll events so the card strip cannot drift behind the open modal bubble.
        }
    }
}

/// 1:1 native SwiftUI port of Kotlin `SideSearchWindowContent` + `SideSearchInputView` +
/// `QuickPasteView` + `SearchTrailingIcon` + `SearchTagsView` + `SidePasteboardContentView` +
/// `ToStartView`.
public struct HistoryPanelView: View {
    @ObservedObject public var store: HistoryStore
    public let notificationStore: NotificationStore?
    public let focusToken: Int
    public let previousAppName: String?
    public let isBubbleOpen: Bool
    public let showTutorialButton: Bool
    public let onSelectPaste: (Int64, PasteWriteMode) -> Void
    public let onPasteSelected: (([Int64], PasteWriteMode) -> Void)?
    public let onOpenTutorial: () -> Void
    public let onClose: () -> Void
    public let onOpenSettings: () -> Void
    public let onOpenTypeMenu: (CGRect) -> Void
    public let onSearchFieldFrameChange: (CGRect) -> Void
    public let onEditPaste: (Int64, CGFloat?) -> Void
    public let onCardCenterXMapChange: ([Int64: CGFloat]) -> Void
    public let onRegisterCardCenterXResolver: ((@escaping @MainActor (Int64) -> CGFloat?) -> Void)?
    public let onBubbleItemsChanged: (() -> Void)?
    public let onRequestBubbleAttention: () -> Void
    /// Optional test hook invoked whenever `HistoryPanelView.body` evaluates.
    public let onBodyEvaluated: (() -> Void)?

    @ObservedObject private var systemAppearance: SystemAppearanceObserver
    private let pluginsStore: PluginsStore
    @State private var tagDragState = TagDragReorderState<PasteTagViewModel>(initial: [])
    @State private var tagFramesById: [Int64: CGRect] = [:]

    @ObservedObject private var localeStore: LocaleStore
    @State private var searchFieldFrame: CGRect = .zero
    @StateObject private var scrollBox = CardStripScrollStateBox()
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private var cardStripScrollController: HorizontalScrollController {
        scrollBox.controller
    }

    private var activeTheme: CrossPasteTheme {
        let isDark = CrossPasteFFI.resolveIsDark(
            themeMode: store.themeMode,
            isSystemDark: systemAppearance.isSystemDark
        )
        return CrossPasteTheme.resolve(isDark: isDark, fontFamily: store.uiFontFamily)
    }

    @MainActor
    public init(
        store: HistoryStore,
        notificationStore: NotificationStore? = nil,
        pluginsStore: PluginsStore? = nil,
        systemAppearance: SystemAppearanceObserver? = nil,
        focusToken: Int,
        previousAppName: String? = nil,
        isBubbleOpen: Bool = false,
        showTutorialButton: Bool = false,
        onSelectPaste: @escaping (Int64, PasteWriteMode) -> Void,
        onPasteSelected: (([Int64], PasteWriteMode) -> Void)? = nil,
        onOpenTutorial: @escaping () -> Void = {},
        onClose: @escaping () -> Void,
        onOpenSettings: @escaping () -> Void = {},
        onOpenTypeMenu: @escaping (CGRect) -> Void = { _ in },
        onSearchFieldFrameChange: @escaping (CGRect) -> Void = { _ in },
        onEditPaste: @escaping (Int64, CGFloat?) -> Void = { _, _ in },
        onCardCenterXMapChange: @escaping ([Int64: CGFloat]) -> Void = { _ in },
        onRegisterCardCenterXResolver: ((@escaping @MainActor (Int64) -> CGFloat?) -> Void)? = nil,
        onBubbleItemsChanged: (() -> Void)? = nil,
        onRequestBubbleAttention: @escaping () -> Void = {},
        onBodyEvaluated: (() -> Void)? = nil
    ) {
        self.store = store
        self.notificationStore = notificationStore
        self.pluginsStore = pluginsStore ?? PluginsStore()
        self._localeStore = ObservedObject(wrappedValue: store.localeStore)
        self._systemAppearance = ObservedObject(wrappedValue: systemAppearance ?? .shared)
        self.focusToken = focusToken
        self.previousAppName = previousAppName
        self.isBubbleOpen = isBubbleOpen
        self.showTutorialButton = showTutorialButton
        self.onSelectPaste = onSelectPaste
        self.onPasteSelected = onPasteSelected
        self.onOpenTutorial = onOpenTutorial
        self.onClose = onClose
        self.onOpenSettings = onOpenSettings
        self.onOpenTypeMenu = onOpenTypeMenu
        self.onSearchFieldFrameChange = onSearchFieldFrameChange
        self.onEditPaste = onEditPaste
        self.onCardCenterXMapChange = onCardCenterXMapChange
        self.onRegisterCardCenterXResolver = onRegisterCardCenterXResolver
        self.onBubbleItemsChanged = onBubbleItemsChanged
        self.onRequestBubbleAttention = onRequestBubbleAttention
        self.onBodyEvaluated = onBodyEvaluated
    }

    public var body: some View {
        let _ = onBodyEvaluated?()
        let metrics = SearchWindowMetrics(searchWindowHeight: store.searchWindowHeight)
        let theme = activeTheme

        ZStack(alignment: .topLeading) {
            VStack(spacing: 0) {
                topBar(theme: theme)
                horizontalCardStrip(metrics: metrics, theme: theme)
            }
            .frame(maxWidth: .infinity, minHeight: metrics.windowHeight, maxHeight: metrics.windowHeight)

            if let notificationStore {
                NotificationToastOverlay(notificationStore: notificationStore, topPadding: 8)
            }

            if isBubbleOpen {
                BubbleModalBarrierView(onPress: onRequestBubbleAttention)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
        .coordinateSpace(name: "SearchWindowSpace")
        .environment(\.crossPasteTheme, theme)
        .environment(\.crossPasteFontFamily, store.uiFontFamily)
        .environment(\.cardScrollActivity, scrollBox.scrollActivity)
        .environment(\.layoutDirection, localeStore.swiftUILayoutDirection)
        .environment(\.colorScheme, theme.colorScheme)
        .preferredColorScheme(theme.colorScheme)
        .onPreferenceChange(SearchFieldFramePreferenceKey.self) { frame in
            if searchFieldFrame != frame {
                searchFieldFrame = frame
            }
            onSearchFieldFrameChange(frame)
        }
        .overlay(alignment: .top) {
            if let banner = store.bannerMessage, !banner.isEmpty {
                toastBanner(banner, theme: theme)
                    .padding(.top, 8)
            }
        }
        .onAppear {
            tagDragState.syncFromSource(store.tags)
            scrollBox.toStartState.updateCardMetrics(
                cardSize: metrics.cardSize,
                spacing: SearchWindowMetrics.padding,
                isRightToLeft: localeStore.swiftUILayoutDirection == .rightToLeft
            )
            let activeStore = store
            let activeLocaleStore = localeStore
            let activeController = scrollBox.controller
            onRegisterCardCenterXResolver? { pasteId in
                guard let index = activeStore.items.firstIndex(where: { $0.id == pasteId }) else {
                    return nil
                }
                let currentMetrics = SearchWindowMetrics(searchWindowHeight: activeStore.searchWindowHeight)
                return activeController.cardCenterX(
                    at: index,
                    cardSize: currentMetrics.cardSize,
                    spacing: SearchWindowMetrics.padding,
                    isRightToLeft: activeLocaleStore.swiftUILayoutDirection == .rightToLeft
                )
            }
        }
        .onChange(of: store.tags) { _, newTags in
            tagDragState.syncFromSource(newTags)
        }
        .onChange(of: store.searchWindowHeight) { _, newHeight in
            let updated = SearchWindowMetrics(searchWindowHeight: newHeight)
            scrollBox.toStartState.updateCardMetrics(
                cardSize: updated.cardSize,
                spacing: SearchWindowMetrics.padding,
                isRightToLeft: localeStore.swiftUILayoutDirection == .rightToLeft
            )
        }
        .onChange(of: localeStore.swiftUILayoutDirection) { _, newDirection in
            scrollBox.toStartState.updateCardMetrics(
                cardSize: metrics.cardSize,
                spacing: SearchWindowMetrics.padding,
                isRightToLeft: newDirection == .rightToLeft
            )
        }
        .onChange(of: store.items) { _, _ in
            if isBubbleOpen {
                onBubbleItemsChanged?()
            }
        }
        .onChange(of: focusToken) { _, _ in
            cardStripScrollController.resetVisibility()
            scrollBox.toStartState.reset()
            scrollBox.scrollActivity.reset()
        }
        .onChange(of: store.items.isEmpty) { _, isEmpty in
            if isEmpty {
                cardStripScrollController.resetVisibility()
                scrollBox.toStartState.reset()
                scrollBox.scrollActivity.reset()
            }
        }
        .sheet(
            isPresented: Binding(
                get: { store.activeDetail != nil },
                set: { presented in
                    if !presented {
                        store.closeDetail()
                    }
                }
            )
        ) {
            if let detail = store.activeDetail {
                PasteDetailSheetView(
                    detail: detail,
                    tags: store.tags,
                    relativeTime: store.relativeTimeLabel(for: detail.id),
                    localeStore: localeStore,
                    onCopy: {
                        store.copyPaste(pasteId: detail.id)
                    },
                    onPaste: { mode in
                        store.closeDetail()
                        onSelectPaste(detail.id, mode)
                    },
                    onToggleTag: { tagId in
                        store.togglePasteTag(pasteId: detail.id, tagId: tagId)
                    },
                    onDelete: {
                        store.deletePaste(pasteId: detail.id)
                    },
                    onClose: {
                        store.closeDetail()
                    }
                )
                .environment(\.crossPasteTheme, theme)
                .environment(\.colorScheme, theme.colorScheme)
                .preferredColorScheme(theme.colorScheme)
            }
        }
        .sheet(item: $store.activeColorEdit) { target in
            ColorPickerSheetView(
                initialArgb: target.initialArgb,
                localeStore: localeStore,
                onSave: { newArgb in
                    store.saveEditedColor(
                        pasteId: target.pasteId,
                        newArgb: newArgb,
                        originalArgb: target.initialArgb
                    )
                },
                onCancel: {
                    store.closeColorPicker()
                }
            )
            .environment(\.crossPasteTheme, theme)
            .environment(\.colorScheme, theme.colorScheme)
            .preferredColorScheme(theme.colorScheme)
        }
    }

    // MARK: - Top Bar (64 pt, matching SideSearchInputView.kt)

    private func topBar(theme: CrossPasteTheme) -> some View {
        GeometryReader { geo in
            let layout = SearchWindowMetrics.topBarColumnWidths(forWindowWidth: geo.size.width)

            HStack(spacing: 0) {
                leftRegion(theme: theme, availableWidth: max(0, layout.sideWidth - 32))
                    .padding(.leading, 32)
                    .frame(width: layout.sideWidth, height: SearchWindowMetrics.topBarHeight, alignment: .leading)
                    .clipped()

                centerSearchField(theme: theme)
                    .frame(width: layout.searchWidth, height: SearchWindowMetrics.topBarHeight)

                rightRegion(theme: theme)
                    .padding(.trailing, 32)
                    .frame(width: layout.sideWidth, height: SearchWindowMetrics.topBarHeight, alignment: .leading)
            }
            .frame(width: geo.size.width, height: SearchWindowMetrics.topBarHeight)
        }
        .frame(maxWidth: .infinity)
        .frame(height: SearchWindowMetrics.topBarHeight)
        .zIndex(10)
    }

    private func leftRegion(theme: CrossPasteTheme, availableWidth: CGFloat) -> some View {
        let unavailableReason: String? = {
            if case let .unavailable(reason) = store.syncStatus {
                return reason
            }
            return nil
        }()
        let hasWarning = unavailableReason != nil
        let showWarningLabel = availableWidth >= 340
        let compactQuickPaste = hasWarning && availableWidth < 230

        return HStack(spacing: 8) {
            if let appName = previousAppName, !appName.isEmpty {
                Text("\(localeStore.t("paste_to")) \(appName)")
                    .font(theme.font(size: 14, weight: .bold))
                    .foregroundStyle(theme.onSurface)
                    .lineLimit(1)
                    .truncationMode(.tail)
                    .layoutPriority(0)

                quickPasteView(theme: theme, compact: compactQuickPaste)
                    .layoutPriority(1)
            }

            Spacer(minLength: 4)

            if showTutorialButton {
                TutorialButton(localeStore: localeStore, action: onOpenTutorial)
                    .padding(.trailing, 18)
                    .fixedSize()
                    .layoutPriority(2)
            }

            if let reason = unavailableReason {
                syncUnavailableIndicator(
                    theme: theme,
                    reason: reason,
                    showLabel: showWarningLabel
                )
                .padding(.trailing, showWarningLabel ? 14 : 8)
                .fixedSize()
                .layoutPriority(2)
            }
        }
    }

    private func syncUnavailableIndicator(
        theme: CrossPasteTheme,
        reason: String,
        showLabel: Bool
    ) -> some View {
        ZStack {
            if showLabel {
                HStack(spacing: 4) {
                    CrossPasteIconView(.warning, size: 14)
                        .foregroundStyle(theme.warningColor)
                    Text(localeStore.t("sync_status_disconnected"))
                        .font(theme.font(size: 11, weight: .medium))
                        .foregroundStyle(theme.warningOnContainer)
                        .lineLimit(1)
                }
                .padding(.horizontal, 8)
                .padding(.vertical, 4)
                .background(theme.warningContainer)
                .clipShape(Capsule())
            } else {
                CrossPasteIconView(.warning, size: 14)
                    .foregroundStyle(theme.warningColor)
                    .frame(width: 24, height: 24)
                    .background(theme.warningContainer)
                    .clipShape(Circle())
            }
        }
        .help("\(localeStore.t("sync_status_disconnected")): \(reason)")
        .accessibilityElement(children: .ignore)
        .accessibilityAddTraits(.isImage)
        .accessibilityIdentifier("SyncUnavailableIndicator")
        .accessibilityLabel(localeStore.t("sync_status_disconnected"))
        .accessibilityValue(reason)
    }

    /// 1:1 port of Kotlin `QuickPasteView.kt` + `KeyboardView.kt`: clickable keycaps `↵` / `Double-click`.
    private func quickPasteView(theme: CrossPasteTheme, compact: Bool = false) -> some View {
        HStack(spacing: 8) {
            QuickPasteKeycapButton(label: "↵", isMonospace: true) {
                pasteCurrentSelection(mode: .default)
            }
            if !compact {
                Text("/")
                    .font(theme.font(size: 14, weight: .regular))
                    .foregroundStyle(theme.onSurface)
                QuickPasteKeycapButton(label: localeStore.t("double_click"), isMonospace: false) {
                    pasteCurrentSelection(mode: .default)
                }
            }
        }
        .fixedSize()
    }

    private func pasteCurrentSelection(mode: PasteWriteMode) {
        let selectedIds = store.selectedCards.map(\.id)
        guard !selectedIds.isEmpty else { return }
        if let onPasteSelected {
            onPasteSelected(selectedIds, mode)
        } else if let firstId = selectedIds.first {
            onSelectPaste(firstId, mode)
        }
    }

    private func centerSearchField(theme: CrossPasteTheme) -> some View {
        let isFocused = store.focusedZone == .searchInput
        let shape = RoundedRectangle(cornerRadius: 8, style: .continuous)
        let onSurfaceNS = NSColor(argb: theme.palette.scheme.onSurface)
        let primaryNS = NSColor(argb: theme.palette.scheme.primary)

        return HStack(spacing: 8) {
            CrossPasteIconView(.search, size: 20)
                .foregroundStyle(theme.primary)

            IMESearchField(
                text: Binding(
                    get: { store.searchText },
                    set: { store.updateSearchText($0) }
                ),
                placeholder: localeStore.t("search_clipboard"),
                focusToken: focusToken,
                isFocused: isFocused,
                textColor: onSurfaceNS,
                placeholderColor: onSurfaceNS.withAlphaComponent(0.5),
                cursorColor: primaryNS,
                onFocusChanged: { focused in
                    if focused && store.focusedZone != .searchInput {
                        store.focusZone(.searchInput)
                    }
                },
                onCaretAtEndChanged: { atEnd in
                    store.isSearchCaretAtEnd = atEnd
                },
                onCommand: handleKeyCommand
            )
            .frame(height: 24)

            if !store.searchText.isEmpty {
                Button {
                    store.clearSearch()
                } label: {
                    CrossPasteIconView(.close, size: 16)
                        .foregroundStyle(theme.onSurfaceVariant)
                        .frame(width: 24, height: 24)
                        .contentShape(Circle())
                }
                .buttonStyle(.plain)
                .help("Clear search")
            }

            typeFilterTrigger
        }
        .padding(.leading, 12)
        .padding(.trailing, 6)
        .frame(height: 40)
        .background(theme.surfaceContainerHighest)
        .overlay(alignment: .bottom) {
            Rectangle()
                .fill(isFocused ? theme.primary : theme.secondary)
                .frame(height: isFocused ? 2 : 1)
        }
        .clipShape(shape)
        .background(
            GeometryReader { geo in
                Color.clear.preference(
                    key: SearchFieldFramePreferenceKey.self,
                    value: geo.frame(in: .named("SearchWindowSpace"))
                )
            }
        )
    }

    private var typeFilterTrigger: some View {
        TopBarIconButton(
            icon: SearchWindowMetrics.icon(for: store.selectedKind),
            iconSize: 20,
            buttonSize: 32,
            helpText: store.selectedKind.map { "Filter: \(SearchWindowMetrics.defaultTypeTitle(for: $0))" } ?? "Filter by type",
            isKeyboardHighlighted: store.focusedZone == .typeFilter && !store.isTypeMenuOpen
        ) {
            onOpenTypeMenu(searchFieldFrame)
        }
    }

    // MARK: - Right Region: Tag Bar + Cancel Cut Pill + Settings Button

    private func rightRegion(theme: CrossPasteTheme) -> some View {
        HStack(spacing: 14) {
            tagBarScrollView
                .frame(maxWidth: .infinity, alignment: .leading)

            if store.pendingCutPasteId != nil {
                cancelCutPill(theme: theme)
            }

            settingsButton
        }
        .padding(.leading, 14)
    }

    private var tagBarScrollView: some View {
        let isTagBarFocused = store.focusedZone == .tagBar && !store.isEditingTag
        let highlightIndex = min(store.highlightedTagIndex, store.tags.count)
        let highlightedTagId = highlightIndex < store.tags.count ? store.tags[highlightIndex].id : nil
        let highlightedScrollTarget = highlightedTagId.map { "tag-\($0)" } ?? "tag-add"

        return ScrollViewReader { proxy in
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 8) {
                    ForEach(tagDragState.displayList, id: \.id) { tag in
                        Group {
                            if store.editingTagId == tag.id {
                                EditableTagChipView(
                                    initialName: tag.name,
                                    color: tag.color,
                                    onSubmit: { submitted in
                                        store.commitTagRename(tagId: tag.id, name: submitted)
                                    },
                                    onCancel: {
                                        store.cancelTagEditing(restorePasteListFocus: true)
                                    }
                                )
                            } else {
                                TagChipPillView(
                                    tag: tag,
                                    isSelected: store.selectedTagId == tag.id,
                                    isHighlighted: isTagBarFocused && tag.id == highlightedTagId,
                                    isDragging: tagDragState.isDragging(tag.id),
                                    dragOffsetX: tagDragState.dragOffsetX,
                                    renameTitle: localeStore.t("rename"),
                                    deleteTitle: localeStore.t("delete"),
                                    onTap: {
                                        store.toggleTagFilter(tag.id)
                                        store.focusZone(.pasteList)
                                    },
                                    onDoubleTap: {
                                        store.startEditingTag(tag.id)
                                    },
                                    onRename: {
                                        store.startEditingTag(tag.id)
                                    },
                                    onSelectColor: { color in
                                        store.updateTagColor(tagId: tag.id, color: color)
                                    },
                                    onDelete: {
                                        store.deleteTag(tagId: tag.id)
                                    },
                                    onDragChanged: { deltaX, isStart in
                                        if isStart {
                                            tagDragState.startDrag(tagId: tag.id, initialDriftX: deltaX)
                                        } else {
                                            tagDragState.handleDragMove(deltaX: deltaX, framesById: tagFramesById)
                                        }
                                    },
                                    onDragEnded: {
                                        if let newOrder = tagDragState.finalizeDrag(persisted: store.tags) {
                                            store.reorderTags(orderedIds: newOrder)
                                        }
                                    },
                                    onDragCancelled: {
                                        tagDragState.cancelDrag(persisted: store.tags)
                                    }
                                )
                            }
                        }
                        .id("tag-\(tag.id)")
                    }

                    if let draft = store.draftNewTag {
                        EditableTagChipView(
                            initialName: draft.name,
                            color: draft.color,
                            onSubmit: { submitted in
                                store.commitNewTag(name: submitted)
                            },
                            onCancel: {
                                store.cancelTagEditing(restorePasteListFocus: true)
                            }
                        )
                        .id("tag-new-\(draft.sortOrder)")
                    }

                    AddTagChipButton(
                        isHighlighted: isTagBarFocused && highlightIndex == store.tags.count
                    ) {
                        store.startCreatingTag()
                    }
                    .id("tag-add")
                }
                .padding(.horizontal, 4)
                .padding(.vertical, 4)
            }
            .coordinateSpace(name: "TagBarSpace")
            .onPreferenceChange(TagChipFramePreferenceKey.self) { frames in
                tagFramesById = frames
            }
            .onChange(of: store.focusedZone) { _, newZone in
                if newZone == .tagBar && !store.isEditingTag {
                    withAnimation(.easeOut(duration: 0.12)) {
                        proxy.scrollTo(highlightedScrollTarget)
                    }
                }
            }
            .onChange(of: store.highlightedTagIndex) { _, _ in
                if store.focusedZone == .tagBar && !store.isEditingTag {
                    withAnimation(.easeOut(duration: 0.12)) {
                        proxy.scrollTo(highlightedScrollTarget)
                    }
                }
            }
            .onChange(of: store.draftNewTag) { _, newDraft in
                if let newDraft {
                    withAnimation(.easeOut(duration: 0.12)) {
                        proxy.scrollTo("tag-new-\(newDraft.sortOrder)", anchor: .trailing)
                    }
                }
            }
            .onChange(of: store.editingTagId) { _, newId in
                if let newId {
                    withAnimation(.easeOut(duration: 0.12)) {
                        proxy.scrollTo("tag-\(newId)")
                    }
                }
            }
        }
    }

    /// 1:1 port of Kotlin `SideSearchInputView.kt` Cancel Cut pill (`height = 20`, radius `4`).
    private func cancelCutPill(theme: CrossPasteTheme) -> some View {
        Button {
            store.cancelCut()
        } label: {
            HStack(spacing: 6) {
                CrossPasteIconView(.undo, size: 14)
                Text(localeStore.t("cancel_cut"))
                    .font(theme.font(size: 11, weight: .medium))
            }
            .foregroundStyle(theme.onPrimary)
            .padding(.horizontal, 8)
            .frame(height: 20)
            .background(theme.primary)
            .clipShape(RoundedRectangle(cornerRadius: 4, style: .continuous))
        }
        .buttonStyle(.plain)
        .help("Restore cut clipboard item")
    }

    private var settingsButton: some View {
        TopBarIconButton(
            icon: .settings,
            iconSize: 20,
            buttonSize: 32,
            helpText: "Settings",
            isKeyboardHighlighted: store.focusedZone == .settings,
            action: onOpenSettings
        )
    }

    // MARK: - Horizontal Card Strip (matching SidePasteboardContentView.kt + ToStartView.kt)

    private func horizontalCardStrip(metrics: SearchWindowMetrics, theme: CrossPasteTheme) -> some View {
        ZStack(alignment: .bottom) {
            Group {
                if store.items.isEmpty {
                    emptyState(theme: theme)
                        .padding(.bottom, SearchWindowMetrics.padding)
                } else {
                    ScrollViewReader { proxy in
                        ScrollView(.horizontal, showsIndicators: false) {
                            let top9IndexById = Dictionary(
                                uniqueKeysWithValues: store.items.prefix(9).enumerated().map { ($0.element.id, $0.offset) }
                            )
                            let lastCardId = store.items.last?.id
                            let loadMoreTriggerIds = Set(store.items.suffix(10).map(\.id))

                            LazyHStack(alignment: .top, spacing: 0) {
                                ForEach(store.items, id: \.id) { card in
                                    PasteCardRowView(
                                        card: card,
                                        index: top9IndexById[card.id] ?? Int.max,
                                        metrics: metrics,
                                        isSelected: store.isCardSelected(card.id),
                                        showTop9: store.showTop9Badges,
                                        relativeTime: store.relativeTimeLabel(for: card.id),
                                        syncProgress: store.syncProgress(for: card.id),
                                        isEditingTitle: store.editingCardTitlePasteId == card.id,
                                        isSearchWindowVisible: store.isSubscribed,
                                        localeStore: localeStore,
                                        tagsProvider: { store.tags },
                                        pasteTagsStateProvider: { store.pasteTagsState(for: card.id) },
                                        connectedDevicesProvider: { store.connectedDevices },
                                        pluginMenuItemsProvider: { pluginsStore.contributedMenuItems(for: card.kind) },
                                        onRequestLoadTags: {
                                            store.loadPasteTagsIfNeeded(pasteId: card.id)
                                        },
                                        onObservePasteTagsChange: { handler in
                                            let activeStore = store
                                            let token = activeStore.observePasteTags(for: card.id, handler: handler)
                                            return { [weak activeStore] in
                                                activeStore?.removePasteTagsObserver(token)
                                            }
                                        },
                                        onSelect: {
                                            store.select(pasteId: card.id, isShiftPressed: false)
                                            store.focusZone(.pasteList)
                                        },
                                        onSelectWithShift: { isShiftPressed in
                                            store.select(pasteId: card.id, isShiftPressed: isShiftPressed)
                                            store.focusZone(.pasteList)
                                        },
                                        onDoubleTap: {
                                            onSelectPaste(card.id, .default)
                                        },
                                        onCopy: {
                                            store.copyPaste(pasteId: card.id)
                                        },
                                        onCut: {
                                            store.cutPaste(pasteId: card.id)
                                        },
                                        onPaste: { mode in
                                            onSelectPaste(card.id, mode)
                                        },
                                        onOpen: {
                                            store.openPasteItem(card)
                                        },
                                        onEdit: {
                                            let resolvedIndex = store.items.firstIndex(where: { $0.id == card.id })
                                            let centerX = resolvedIndex.flatMap { idx in
                                                cardStripScrollController.cardCenterX(
                                                    at: idx,
                                                    cardSize: metrics.cardSize,
                                                    spacing: SearchWindowMetrics.padding,
                                                    isRightToLeft: localeStore.swiftUILayoutDirection == .rightToLeft
                                                )
                                            }
                                            onEditPaste(card.id, centerX)
                                        },
                                        onOpenDetail: {
                                            store.openDetail(pasteId: card.id)
                                        },
                                        onBeginTitleEdit: {
                                            store.editingCardTitlePasteId = card.id
                                        },
                                        onEndTitleEdit: {
                                            if store.editingCardTitlePasteId == card.id {
                                                store.editingCardTitlePasteId = nil
                                            }
                                        },
                                        onCommitTitle: { newTitle, completion in
                                            store.updatePasteTitle(
                                                pasteId: card.id,
                                                title: newTitle,
                                                completion: completion
                                            )
                                        },
                                        onExtractText: {
                                            store.extractTextFromPaste(card)
                                        },
                                        onRunPlugin: { directoryPath, actionId in
                                            pluginsStore.runPlugin(
                                                directoryPath: directoryPath,
                                                pasteId: card.id,
                                                actionId: actionId
                                            )
                                        },
                                        onToggleTag: { tagId in
                                            store.togglePasteTag(pasteId: card.id, tagId: tagId)
                                        },
                                        onRetryLoadTags: {
                                            store.loadPasteTagsIfNeeded(pasteId: card.id, forceRetry: true)
                                        },
                                        onSyncToDevice: { device in
                                            store.syncPasteToDevice(pasteId: card.id, device: device)
                                        },
                                        onLoadDetailForDragAsync: { completion in
                                            store.loadDetailForDragAsync(pasteId: card.id, completion: completion)
                                        },
                                        onDelete: {
                                            store.deletePaste(pasteId: card.id)
                                        }
                                    )
                                    // Keep the leading (and last-card trailing) spacing inside each
                                    // keyed item container (matching Kotlin SidePasteboardContentView)
                                    // so `proxy.scrollTo(firstId, anchor: .leading)` preserves the left
                                    // padding instead of pinning the first card flush to x = 0.
                                    .padding(.leading, SearchWindowMetrics.padding)
                                    .padding(
                                        .trailing,
                                        card.id == lastCardId ? SearchWindowMetrics.padding : 0
                                    )
                                    .id(card.id)
                                    .transition(.asymmetric(insertion: .identity, removal: .opacity))
                                    .onAppear {
                                        if loadMoreTriggerIds.contains(card.id) {
                                            store.loadMoreIfNeeded()
                                        }
                                    }
                                }

                                if store.hasMore {
                                    VStack {
                                        if store.isLoadingMore {
                                            ProgressView()
                                                .controlSize(.small)
                                        } else {
                                            Button("Load more") {
                                                store.loadMoreIfNeeded()
                                            }
                                            .buttonStyle(.borderless)
                                        }
                                    }
                                    .frame(width: metrics.cardSize, height: metrics.cardSize)
                                    .padding(.trailing, SearchWindowMetrics.padding)
                                }
                            }
                            .animation(
                                reduceMotion ? nil : .easeOut(duration: 0.22),
                                value: store.itemRemovalRevision
                            )
                            .padding(.bottom, SearchWindowMetrics.padding)
                            .background(HorizontalScrollObserver(controller: cardStripScrollController))
                        }
                        .onChange(of: store.scrollToSelectionRequest) { _, request in
                            guard let request else { return }
                            if localeStore.swiftUILayoutDirection == .leftToRight,
                               let index = store.items.firstIndex(where: { $0.id == request.pasteId }),
                               cardStripScrollController.ensureCardVisible(
                                   at: index,
                                   cardSize: metrics.cardSize,
                                   spacing: SearchWindowMetrics.padding,
                                   animated: !reduceMotion
                               )
                            {
                                return
                            }
                            withAnimation(reduceMotion ? nil : .easeOut(duration: 0.12)) {
                                proxy.scrollTo(request.pasteId)
                            }
                        }
                        .onChange(of: store.scrollToTopToken) { _, _ in
                            if let firstId = store.items.first?.id {
                                withAnimation(reduceMotion ? nil : .easeOut(duration: 0.18)) {
                                    proxy.scrollTo(firstId, anchor: .leading)
                                }
                            }
                        }
                    }
                }
            }

            if !store.items.isEmpty {
                HorizontalStripScrollbarView(controller: cardStripScrollController)
            }
        }
        .overlay(alignment: .bottomTrailing) {
            ToStartButtonOverlay(
                state: scrollBox.toStartState,
                theme: theme,
                helpText: localeStore.t("scroll_to_top")
            ) {
                store.scrollToStart()
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private func emptyState(theme: CrossPasteTheme) -> some View {
        let hasFilters = !store.searchText.isEmpty || store.selectedKind != nil || store.selectedTagId != nil
        return VStack(spacing: 8) {
            if hasFilters {
                CrossPasteIconView(.contentPaste, size: 28)
                    .foregroundStyle(theme.onSurfaceVariant)
                Text(localeStore.t("no_matching_items"))
                    .font(theme.font(size: 13, weight: .medium))
                    .foregroundStyle(theme.onSurfaceVariant)
                Button(localeStore.t("clear_filters")) {
                    store.clearFilters()
                }
                .buttonStyle(.link)
                .font(theme.font(size: 12))
            } else {
                // 1:1 with Kotlin `PasteEmptyScreenView.kt`: centered `titleLarge` (22 pt)
                // `onSurface` text, no icon.
                Text(localeStore.t("no_pasteboard_activity_detected_yet"))
                    .font(theme.font(size: 22))
                    .foregroundStyle(theme.onSurface)
                    .multilineTextAlignment(.center)
                    .padding(.horizontal, 24)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private func toastBanner(_ message: String, theme: CrossPasteTheme) -> some View {
        HStack(spacing: 6) {
            CrossPasteIconView(.infoFilled, size: 14)
                .foregroundStyle(theme.primary)
            Text(message)
                .font(theme.font(size: 11, weight: .medium))
                .foregroundStyle(theme.onSurface)
                .lineLimit(1)
            Button {
                store.bannerMessage = nil
            } label: {
                CrossPasteIconView(.close, size: 12)
                    .foregroundStyle(theme.onSurfaceVariant)
            }
            .buttonStyle(.plain)
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 5)
        .background(theme.surfaceBright)
        .clipShape(Capsule())
        .overlay(
            Capsule().strokeBorder(theme.outlineVariant, lineWidth: 1)
        )
        .shadow(color: .black.opacity(0.14), radius: 4, y: 2)
    }

    private func handleKeyCommand(_ command: IMEKeyCommand) {
        switch command {
        case .moveUp:
            break
        case .moveLeft:
            store.moveSelection(delta: -1)
        case .moveDown:
            store.focusZone(.pasteList)
        case .moveRight:
            if store.isSearchCaretAtEnd {
                store.focusZone(.typeFilter)
            } else {
                store.moveSelection(delta: 1)
            }
        case let .submit(primaryOnly):
            pasteCurrentSelection(mode: primaryOnly ? .primaryOnly : .default)
        case .cancel:
            if store.isTypeMenuOpen {
                store.closeTypeMenu()
            } else if store.activeColorEdit != nil {
                store.closeColorPicker()
            } else if store.activeDetail != nil {
                store.closeDetail()
            } else {
                onClose()
            }
        }
    }
}
