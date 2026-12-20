import CrossPasteFFI
import Foundation
import SwiftUI

// MARK: - 5-Zone Keyboard Focus Navigation (1:1 port of Kotlin SearchWindowKeys.kt)

public enum SearchFocusZone: Equatable, Hashable, Sendable {
    case searchInput
    case typeFilter
    case tagBar
    case settings
    case pasteList
}

public enum SearchKeyPhase: Equatable, Sendable {
    case preview
    case bubble
}

public enum SearchKeyCode: Equatable, Sendable {
    case tab
    case enter
    case space
    case left
    case right
    case up
    case down
    case letterN
    case letterP
    case escape
    case other
}

public struct SearchKeyStroke: Equatable, Sendable {
    public let key: SearchKeyCode
    public let isCtrlPressed: Bool
    public let isShiftPressed: Bool
    public let isAltPressed: Bool
    public let isMetaPressed: Bool

    public init(
        key: SearchKeyCode,
        isCtrlPressed: Bool = false,
        isShiftPressed: Bool = false,
        isAltPressed: Bool = false,
        isMetaPressed: Bool = false
    ) {
        self.key = key
        self.isCtrlPressed = isCtrlPressed
        self.isShiftPressed = isShiftPressed
        self.isAltPressed = isAltPressed
        self.isMetaPressed = isMetaPressed
    }

    public var hasNoModifier: Bool {
        !isCtrlPressed && !isShiftPressed && !isAltPressed && !isMetaPressed
    }
}

public struct SearchKeyState: Equatable, Sendable {
    public let zone: SearchFocusZone
    public let isSearchCaretAtEnd: Bool
    public let isSearchEmpty: Bool
    public let isTypeMenuOpen: Bool
    public let isRightToLeft: Bool

    public init(
        zone: SearchFocusZone,
        isSearchCaretAtEnd: Bool = true,
        isSearchEmpty: Bool = true,
        isTypeMenuOpen: Bool = false,
        isRightToLeft: Bool = false
    ) {
        self.zone = zone
        self.isSearchCaretAtEnd = isSearchCaretAtEnd
        self.isSearchEmpty = isSearchEmpty
        self.isTypeMenuOpen = isTypeMenuOpen
        self.isRightToLeft = isRightToLeft
    }
}

public enum SearchWindowKeyAction: Equatable, Sendable {
    case paste
    case selectPrev
    case selectNext
    case openTypeMenu
    case highlightPrevType
    case highlightNextType
    case confirmType
    case highlightPrevTag
    case highlightNextTag
    case activateTag
    case openSettings
    case focusSearchInput
    case focusTypeFilter
    case focusTagBar
    case focusTagBarEnd
    case focusSettings
    case focusPasteList
    case consume
}

/// Thin Swift adapter over `crosspaste_ui_core::search_navigation::resolve_search_window_key`.
public enum SearchWindowKeyRouter {
    public static func resolve(
        phase: SearchKeyPhase,
        state: SearchKeyState,
        stroke: SearchKeyStroke
    ) -> SearchWindowKeyAction? {
        guard let resolved = CrossPasteFFI.resolveSearchWindowKey(
            phase: ffiPhase(phase),
            state: UiSearchKeyState(
                zone: ffiZone(state.zone),
                isSearchCaretAtEnd: state.isSearchCaretAtEnd,
                isSearchEmpty: state.isSearchEmpty,
                isTypeMenuOpen: state.isTypeMenuOpen,
                isRightToLeft: state.isRightToLeft,
                isComposing: false
            ),
            stroke: UiSearchKeyStroke(
                key: ffiKey(stroke.key),
                ctrl: stroke.isCtrlPressed,
                shift: stroke.isShiftPressed,
                alt: stroke.isAltPressed,
                meta: stroke.isMetaPressed
            )
        ) else {
            return nil
        }
        return mapAction(resolved)
    }

    private static func ffiPhase(_ phase: SearchKeyPhase) -> UiSearchKeyPhase {
        switch phase {
        case .preview: return .preview
        case .bubble: return .bubble
        }
    }

    private static func ffiZone(_ zone: SearchFocusZone) -> UiSearchFocusZone {
        switch zone {
        case .searchInput: return .searchInput
        case .typeFilter: return .typeFilter
        case .tagBar: return .tagBar
        case .settings: return .settings
        case .pasteList: return .pasteList
        }
    }

    private static func ffiKey(_ key: SearchKeyCode) -> UiSearchKeyCode {
        switch key {
        case .tab: return .tab
        case .enter: return .enter
        case .space: return .space
        case .left: return .left
        case .right: return .right
        case .up: return .up
        case .down: return .down
        case .letterN: return .letterN
        case .letterP: return .letterP
        case .escape: return .escape
        case .other: return .other
        }
    }

    private static func mapAction(_ action: UiSearchWindowKeyAction) -> SearchWindowKeyAction {
        switch action {
        case .paste: return .paste
        case .selectPrev: return .selectPrev
        case .selectNext: return .selectNext
        case .openTypeMenu: return .openTypeMenu
        case .highlightPrevType: return .highlightPrevType
        case .highlightNextType: return .highlightNextType
        case .confirmType: return .confirmType
        case .highlightPrevTag: return .highlightPrevTag
        case .highlightNextTag: return .highlightNextTag
        case .activateTag: return .activateTag
        case .openSettings: return .openSettings
        case .focusSearchInput: return .focusSearchInput
        case .focusTypeFilter: return .focusTypeFilter
        case .focusTagBar: return .focusTagBar
        case .focusTagBarEnd: return .focusTagBarEnd
        case .focusSettings: return .focusSettings
        case .focusPasteList: return .focusPasteList
        case .consume: return .consume
        }
    }
}

// MARK: - Keyboard Highlight Ring (1:1 port of Kotlin KeyboardHighlightRing.kt)

public struct KeyboardHighlightRingModifier: ViewModifier {
    public let visible: Bool
    public let outset: CGFloat
    public let cornerRadius: CGFloat?

    @Environment(\.crossPasteTheme) private var theme

    public init(visible: Bool, outset: CGFloat = 2, cornerRadius: CGFloat? = nil) {
        self.visible = visible
        self.outset = outset
        self.cornerRadius = cornerRadius
    }

    public func body(content: Content) -> some View {
        content.overlay {
            if visible {
                GeometryReader { geo in
                    let stroke: CGFloat = 1.5
                    let inset = outset + (outset > 0 ? stroke / 2 : -stroke / 2)
                    let radius = (cornerRadius ?? (geo.size.height / 2)) + inset
                    RoundedRectangle(cornerRadius: max(0, radius), style: .continuous)
                        .stroke(theme.primary, lineWidth: stroke)
                        .frame(
                            width: geo.size.width + inset * 2,
                            height: geo.size.height + inset * 2
                        )
                        .position(x: geo.size.width / 2, y: geo.size.height / 2)
                }
                .allowsHitTesting(false)
            }
        }
    }
}

public extension View {
    func keyboardHighlightRing(
        visible: Bool,
        outset: CGFloat = 2,
        cornerRadius: CGFloat? = nil
    ) -> some View {
        modifier(KeyboardHighlightRingModifier(visible: visible, outset: outset, cornerRadius: cornerRadius))
    }
}

// MARK: - Tag Drag Reorder State (1:1 port of Kotlin SearchTagsView.kt TagDragState)

public protocol TagReorderable: Equatable {
    var id: Int64 { get }
}

extension PasteTagViewModel: TagReorderable {}

/// Pure horizontal center-crossed-center drag reorder state for tag chips.
public struct TagDragReorderState<Item: TagReorderable>: Equatable {
    public private(set) var displayList: [Item]
    public private(set) var draggingTagId: Int64?
    public private(set) var dragOffsetX: CGFloat = 0

    public init(initial: [Item]) {
        self.displayList = initial
    }

    public func isDragging(_ tagId: Int64) -> Bool {
        draggingTagId == tagId
    }

    public mutating func syncFromSource(_ source: [Item]) {
        if draggingTagId == nil {
            displayList = source
        }
    }

    public mutating func startDrag(tagId: Int64, initialDriftX: CGFloat = 0) {
        draggingTagId = tagId
        dragOffsetX = initialDriftX
    }

    /// Updates horizontal drag offset and swaps once the dragged chip's center crosses a neighbor's center.
    public mutating func handleDragMove(deltaX: CGFloat, framesById: [Int64: CGRect]) {
        guard let draggingId = draggingTagId else {
            dragOffsetX += deltaX
            return
        }
        let displayIds = displayList.map(\.id)
        let slots: [UiTagDragSlot] = displayIds.compactMap { id in
            guard let frame = framesById[id] else { return nil }
            return UiTagDragSlot(tagId: id, minX: Double(frame.minX), width: Double(frame.width))
        }
        let step = CrossPasteFFI.computeTagDragMove(
            displayIds: displayIds,
            draggingTagId: draggingId,
            currentOffsetX: Double(dragOffsetX),
            deltaX: Double(deltaX),
            slots: slots
        )
        dragOffsetX = CGFloat(step.nextOffsetX)
        guard step.swapped else { return }
        let from = Int(step.fromIndex)
        let to = Int(step.toIndex)
        guard from >= 0, from < displayList.count, to >= 0, to < displayList.count, from != to else {
            return
        }
        let moved = displayList.remove(at: from)
        displayList.insert(moved, at: to)
    }

    /// Clears drag state and returns the new ordered IDs if changed relative to `persisted`, else `nil`.
    public mutating func finalizeDrag(persisted: [Item]) -> [Int64]? {
        let finalIds = displayList.map(\.id)
        draggingTagId = nil
        dragOffsetX = 0
        return finalIds != persisted.map(\.id) ? finalIds : nil
    }

    public mutating func cancelDrag(persisted: [Item]) {
        displayList = persisted
        draggingTagId = nil
        dragOffsetX = 0
    }
}

// MARK: - Title Edit Committer (1:1 port of Kotlin TitleEditCommitter.kt)

/// Serializes commits of a single inline card title edit session so Enter and focus-loss
/// cannot double-commit; blank text reverts immediately, and save failures unlock for retry.
@MainActor
public final class TitleEditCommitter {
    private var committing = false

    public init() {}

    public func reset() {
        committing = false
    }

    public func commit(
        text: String,
        originalTitle: String,
        updateName: @escaping (String, @escaping @MainActor (Bool) -> Void) -> Void,
        onRevert: @escaping @MainActor () -> Void,
        onSaved: @escaping @MainActor (String) -> Void,
        onFailure: @escaping @MainActor () -> Void
    ) {
        guard !committing else { return }
        committing = true
        switch CrossPasteFFI.decideTitleEdit(originalTitle: originalTitle, editedText: text) {
        case .revert:
            committing = false
            onRevert()
        case let .unchanged(trimmed):
            committing = false
            onSaved(trimmed)
        case let .commit(trimmed):
            updateName(trimmed) { [weak self] succeeded in
                if succeeded {
                    self?.committing = false
                    onSaved(trimmed)
                } else {
                    self?.committing = false
                    onFailure()
                }
            }
        }
    }
}
