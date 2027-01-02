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
struct EditableTagChipView: View {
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

/// Read-only tag pill chip matching Kotlin `TagChip` (`EditableTagChip.kt`) with opaque pastel
/// tint, rest/hover/selected border + 1pt bottom lip, hover highlight, and drag lift styling.
struct TagChipPillView: View {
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
