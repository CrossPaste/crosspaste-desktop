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

/// 1:1 port of Kotlin `resolveSearchWindowKey` (`SearchWindowKeys.kt`).
public enum SearchWindowKeyRouter {
    private static let tabOrder: [(SearchFocusZone, SearchWindowKeyAction)] = [
        (.searchInput, .focusSearchInput),
        (.typeFilter, .focusTypeFilter),
        (.tagBar, .focusTagBar),
        (.settings, .focusSettings),
        (.pasteList, .focusPasteList),
    ]

    private static let selfContainedZones: Set<SearchFocusZone> = [
        .typeFilter,
        .tagBar,
        .settings,
    ]

    public static func resolve(
        phase: SearchKeyPhase,
        state: SearchKeyState,
        stroke: SearchKeyStroke
    ) -> SearchWindowKeyAction? {
        switch phase {
        case .preview:
            return resolveTabKey(zone: state.zone, stroke: stroke)
                ?? resolvePreviewKey(state: state, stroke: stroke)
        case .bubble:
            return resolveBubbleKey(state: state, stroke: stroke)
        }
    }

    private static func logicalKey(_ key: SearchKeyCode, isRightToLeft: Bool) -> SearchKeyCode {
        guard isRightToLeft else { return key }
        switch key {
        case .left: return .right
        case .right: return .left
        default: return key
        }
    }

    private static func resolveTabKey(
        zone: SearchFocusZone,
        stroke: SearchKeyStroke
    ) -> SearchWindowKeyAction? {
        guard stroke.key == .tab, !stroke.isCtrlPressed, !stroke.isAltPressed, !stroke.isMetaPressed else {
            return nil
        }
        guard let index = tabOrder.firstIndex(where: { $0.0 == zone }) else { return nil }
        let step = stroke.isShiftPressed ? tabOrder.count - 1 : 1
        let target = tabOrder[(index + step) % tabOrder.count].1
        if stroke.isShiftPressed && target == .focusTagBar {
            return .focusTagBarEnd
        }
        return target
    }

    private static func resolvePreviewKey(
        state: SearchKeyState,
        stroke: SearchKeyStroke
    ) -> SearchWindowKeyAction? {
        let key = logicalKey(stroke.key, isRightToLeft: state.isRightToLeft)
        switch state.zone {
        case .searchInput:
            if key == .down {
                return .focusPasteList
            }
            // In RTL layouts, logical string end is not guaranteed to be the visual left edge
            // for LTR/bidirectional queries (e.g. "file.pdf"), so only transfer focus on physical
            // left arrow when the search field is empty; otherwise let AppKit move the caret.
            let canLeaveSearchInput = state.isRightToLeft ? state.isSearchEmpty : state.isSearchCaretAtEnd
            if key == .right && stroke.hasNoModifier && canLeaveSearchInput {
                return .focusTypeFilter
            }
            return nil

        case .typeFilter:
            return state.isTypeMenuOpen
                ? resolveTypeMenuKey(stroke: stroke)
                : resolveTypeFilterKey(key: key)

        case .tagBar:
            switch key {
            case .left: return .highlightPrevTag
            case .right: return .highlightNextTag
            case .enter, .space: return .activateTag
            case .down: return .focusPasteList
            default: return nil
            }

        case .settings:
            switch key {
            case .left: return .focusTagBarEnd
            case .enter, .space: return .openSettings
            case .down: return .focusPasteList
            default: return nil
            }

        case .pasteList:
            return nil
        }
    }

    private static func resolveTypeFilterKey(key: SearchKeyCode) -> SearchWindowKeyAction {
        switch key {
        case .enter, .space: return .openTypeMenu
        case .left, .up: return .focusSearchInput
        case .right: return .focusTagBar
        case .down: return .focusPasteList
        default: return .consume
        }
    }

    private static func resolveTypeMenuKey(stroke: SearchKeyStroke) -> SearchWindowKeyAction {
        switch stroke.key {
        case .up: return .highlightPrevType
        case .down: return .highlightNextType
        case .enter, .space: return .confirmType
        default: return .consume
        }
    }

    private static func resolveBubbleKey(
        state: SearchKeyState,
        stroke: SearchKeyStroke
    ) -> SearchWindowKeyAction? {
        if selfContainedZones.contains(state.zone) {
            return nil
        }
        let key = logicalKey(stroke.key, isRightToLeft: state.isRightToLeft)
        switch key {
        case .enter: return .paste
        case .up: return .focusSearchInput
        case .left: return .selectPrev
        case .right: return .selectNext
        case .letterN: return stroke.isCtrlPressed ? .selectNext : nil
        case .letterP: return stroke.isCtrlPressed ? .selectPrev : nil
        default: return nil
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
        dragOffsetX += deltaX
        guard let draggingId = draggingTagId,
              let draggedFrame = framesById[draggingId]
        else {
            return
        }
        let draggedCenter = draggedFrame.midX + dragOffsetX

        guard let target = framesById.first(where: { otherId, otherFrame in
            guard otherId != draggingId else { return false }
            let otherCenter = otherFrame.midX
            if otherFrame.minX > draggedFrame.minX {
                return draggedCenter > otherCenter
            } else if otherFrame.minX < draggedFrame.minX {
                return draggedCenter < otherCenter
            }
            return false
        }) else {
            return
        }

        guard let from = displayList.firstIndex(where: { $0.id == draggingId }),
              let to = displayList.firstIndex(where: { $0.id == target.key }),
              from != to
        else {
            return
        }

        // Compensate using the dragged chip's post-swap layout origin (accounting for unequal widths):
        // - Moving right: dragged chip lands at `target.maxX - draggedFrame.width`.
        // - Moving left: dragged chip lands at `target.minX`.
        let newDraggedMinX: CGFloat = target.value.minX > draggedFrame.minX
            ? (target.value.maxX - draggedFrame.width)
            : target.value.minX
        dragOffsetX += (draggedFrame.minX - newDraggedMinX)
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
