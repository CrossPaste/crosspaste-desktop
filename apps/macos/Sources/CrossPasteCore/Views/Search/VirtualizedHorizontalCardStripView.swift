import AppKit
import CrossPasteFFI
import SwiftUI

/// Pure O(1) horizontal geometry math for the virtualized clipboard card strip (matching Kotlin
/// `SidePasteboardContentView` leading/inter-item/trailing `SearchWindowMetrics.padding` spacing).
public struct VirtualizedCardStripGeometry: Equatable, Sendable {
    public static var defaultOverscanCards: Int {
        Int(virtualStripDefaultOverscanCards())
    }

    public let cardSize: CGFloat
    public let spacing: CGFloat

    public init(cardSize: CGFloat, spacing: CGFloat = SearchWindowMetrics.padding) {
        self.cardSize = max(1, cardSize)
        self.spacing = max(0, spacing)
    }

    public var stride: CGFloat {
        max(1, cardSize + spacing)
    }

    private func makeMetrics(
        itemCount: Int,
        hasMore: Bool,
        isRightToLeft: Bool
    ) -> UiVirtualStripMetrics {
        UiVirtualStripMetrics(
            itemCount: UInt32(max(0, itemCount)),
            cardSize: Double(cardSize),
            spacing: Double(spacing),
            leadingPadding: Double(spacing),
            trailingPadding: Double(spacing),
            extraTrailingWidth: hasMore ? Double(stride) : 0.0,
            isRtl: isRightToLeft
        )
    }

    public func contentWidth(itemCount: Int, hasMore: Bool) -> CGFloat {
        CGFloat(
            computeVirtualStripContentWidth(
                metrics: makeMetrics(itemCount: itemCount, hasMore: hasMore, isRightToLeft: false)
            )
        )
    }

    public func cardOriginX(
        at index: Int,
        itemCount: Int,
        hasMore: Bool,
        viewportWidth: CGFloat,
        isRightToLeft: Bool
    ) -> CGFloat {
        CGFloat(
            computeVirtualCardOriginX(
                metrics: makeMetrics(itemCount: itemCount, hasMore: hasMore, isRightToLeft: isRightToLeft),
                index: UInt32(max(0, index)),
                viewportWidth: Double(max(0, viewportWidth))
            )
        )
    }

    public func footerOriginX(
        itemCount: Int,
        hasMore: Bool,
        viewportWidth: CGFloat,
        isRightToLeft: Bool
    ) -> CGFloat {
        cardOriginX(
            at: itemCount,
            itemCount: itemCount,
            hasMore: hasMore,
            viewportWidth: viewportWidth,
            isRightToLeft: isRightToLeft
        )
    }

    /// Returns the half-open index range of cards intersecting `[offsetX, offsetX + viewportWidth]`
    /// expanded by `overscan` cards on each side.
    public func visibleIndexRange(
        offsetX: CGFloat,
        viewportWidth: CGFloat,
        itemCount: Int,
        hasMore: Bool,
        isRightToLeft: Bool,
        overscan: Int = VirtualizedCardStripGeometry.defaultOverscanCards
    ) -> Range<Int> {
        let window = computeVirtualStripWindow(
            metrics: makeMetrics(itemCount: itemCount, hasMore: hasMore, isRightToLeft: isRightToLeft),
            scrollOffsetX: Double(offsetX),
            viewportWidth: Double(viewportWidth),
            overscanCards: UInt32(max(0, overscan)),
            useUnmeasuredFallback: false
        )
        let start = Int(window.mountedStart)
        let end = Int(window.mountedEnd)
        guard start < end else { return 0 ..< 0 }
        return start ..< end
    }

    public func isFooterVisible(
        offsetX: CGFloat,
        viewportWidth: CGFloat,
        itemCount: Int,
        hasMore: Bool,
        isRightToLeft: Bool,
        overscan: Int = VirtualizedCardStripGeometry.defaultOverscanCards
    ) -> Bool {
        guard hasMore, itemCount > 0, viewportWidth > 0 else { return false }
        let footerLeft = footerOriginX(
            itemCount: itemCount,
            hasMore: hasMore,
            viewportWidth: viewportWidth,
            isRightToLeft: isRightToLeft
        )
        let footerRight = footerLeft + cardSize
        let overscanPx = CGFloat(max(0, overscan)) * stride
        let minX = max(0, offsetX) - overscanPx
        let maxX = max(0, offsetX) + viewportWidth + overscanPx
        return footerRight > minX && footerLeft < maxX
    }

    public func shouldTriggerPagination(
        offsetX: CGFloat,
        viewportWidth: CGFloat,
        itemCount: Int,
        hasMore: Bool,
        isRightToLeft: Bool
    ) -> Bool {
        let width = contentWidth(itemCount: itemCount, hasMore: hasMore)
        return shouldTriggerVirtualPagination(
            scrollOffsetX: Double(offsetX),
            viewportWidth: Double(viewportWidth),
            contentWidth: Double(width),
            hasMore: hasMore,
            isRtl: isRightToLeft
        )
    }
}

/// Flipped document view inside `VirtualizedCardScrollView` so cards align to `y = 0` with bottom
/// padding reserved for the horizontal overlay scrollbar.
fileprivate final class VirtualizedFlippedDocumentView: NSView {
    override var isFlipped: Bool { true }
}

/// AppKit `NSScrollView` hosting an O(1) recycled pool of SwiftUI `PasteCardRowView` cells.
///
/// Discovered automatically by `FloatingPanelController.enclosingHorizontalScrollView(for:)` so
/// native trackpad gestures, 120Hz `SmoothHorizontalWheelAnimator`, `HorizontalScrollController`,
/// `ToStartButtonOverlay`, and bubble-editor anchor geometry all operate without SwiftUI
/// `LazyHStack` retaining off-screen view trees.
public final class VirtualizedCardScrollView: NSScrollView {
    var onLayout: (() -> Void)?
    var activeCellCountProvider: (() -> Int)?
    var recycledPoolCountProvider: (() -> Int)?

    var activeCellCountForTesting: Int {
        activeCellCountProvider?() ?? 0
    }

    var recycledPoolCountForTesting: Int {
        recycledPoolCountProvider?() ?? 0
    }

    public override func layout() {
        super.layout()
        onLayout?()
    }
}

private struct VirtualizedCardCellRoot: View {
    static let empty = VirtualizedCardCellRoot(cardId: nil, content: nil)

    let cardId: Int64?
    let content: AnyView?

    var body: some View {
        if let cardId, let content {
            content.id(cardId)
        } else {
            Color.clear
        }
    }
}

private struct VirtualizedLoadMoreFooterView: View {
    let isLoadingMore: Bool
    let cardSize: CGFloat
    let onLoadMore: () -> Void

    var body: some View {
        VStack {
            if isLoadingMore {
                ProgressView()
                    .controlSize(.small)
            } else {
                Button("Load more") {
                    onLoadMore()
                }
                .buttonStyle(.borderless)
            }
        }
        .frame(width: cardSize, height: cardSize)
    }
}

/// True O(1) virtualized horizontal card strip backed by AppKit `NSScrollView` and a bounded pool
/// of recycled `NSHostingView` cells. Only cards intersecting the live viewport (plus a 2-card
/// overscan buffer on each side) exist in memory at any time, keeping memory flat even after
/// scrolling through thousands of clipboard entries.
struct VirtualizedHorizontalCardStripView: NSViewRepresentable {
    let store: HistoryStore
    let pluginsStore: PluginsStore
    let localeStore: LocaleStore
    let scrollController: HorizontalScrollController
    let metrics: SearchWindowMetrics
    let theme: CrossPasteTheme
    let colorScheme: ColorScheme
    let fontFamily: String?
    let layoutDirection: SwiftUI.LayoutDirection
    let reduceMotion: Bool
    let items: [PasteCardViewModel]
    let selectedPasteIds: Set<Int64>
    let showTop9Badges: Bool
    let relativeTimeLabels: [Int64: String]
    let syncProgressByPasteId: [Int64: Float]
    let downloadingOriginalPasteIds: Set<Int64>
    let editingCardTitlePasteId: Int64?
    let isSearchWindowVisible: Bool
    let hasMore: Bool
    let isLoadingMore: Bool
    let itemRemovalRevision: Int
    let scrollToTopToken: Int
    let scrollToTopAnimated: Bool
    let scrollToSelectionRequest: SelectionScrollRequest?
    let localeCode: String
    let onSelectPaste: (Int64, PasteWriteMode) -> Void
    let onEditPaste: (Int64, CGFloat?) -> Void

    func makeCoordinator() -> Coordinator {
        Coordinator(parent: self)
    }

    func makeNSView(context: Context) -> VirtualizedCardScrollView {
        let scrollView = VirtualizedCardScrollView()
        scrollView.hasHorizontalScroller = false
        scrollView.hasVerticalScroller = false
        scrollView.autohidesScrollers = true
        scrollView.drawsBackground = false
        scrollView.borderType = .noBorder
        scrollView.horizontalScrollElasticity = .automatic
        scrollView.verticalScrollElasticity = .none
        scrollView.automaticallyAdjustsContentInsets = false
        scrollView.contentInsets = NSEdgeInsetsZero

        let documentView = VirtualizedFlippedDocumentView(frame: .zero)
        scrollView.documentView = documentView

        let coordinator = context.coordinator
        coordinator.attach(scrollView: scrollView, documentView: documentView)
        scrollView.onLayout = { [weak coordinator] in
            coordinator?.handleScrollViewLayout()
        }
        scrollView.activeCellCountProvider = { [weak coordinator] in
            coordinator?.activeCellCount ?? 0
        }
        scrollView.recycledPoolCountProvider = { [weak coordinator] in
            coordinator?.recycledPoolCount ?? 0
        }

        coordinator.applyUpdate(from: self, isInitial: true)
        return scrollView
    }

    func updateNSView(_ nsView: VirtualizedCardScrollView, context: Context) {
        context.coordinator.applyUpdate(from: self, isInitial: false)
    }

    static func dismantleNSView(_ nsView: VirtualizedCardScrollView, coordinator: Coordinator) {
        nsView.onLayout = nil
        nsView.activeCellCountProvider = nil
        nsView.recycledPoolCountProvider = nil
        coordinator.teardown()
    }

    @MainActor
    final class Coordinator: NSObject {
        private struct CellRenderSignature: Equatable {
            let card: PasteCardViewModel
            let top9Index: Int
            let metrics: SearchWindowMetrics
            let isSelected: Bool
            let showTop9: Bool
            let relativeTime: String
            let syncProgress: Float?
            let isDownloadingOriginal: Bool
            let isEditingTitle: Bool
            let isSearchWindowVisible: Bool
            let theme: CrossPasteTheme
            let colorScheme: ColorScheme
            let fontFamily: String?
            let layoutDirection: SwiftUI.LayoutDirection
            let localeCode: String
        }

        private struct FooterRenderSignature: Equatable {
            let isLoadingMore: Bool
            let cardSize: CGFloat
            let theme: CrossPasteTheme
            let colorScheme: ColorScheme
            let layoutDirection: SwiftUI.LayoutDirection
        }

        @MainActor
        private final class CardCell {
            let hostingView: NSHostingView<VirtualizedCardCellRoot>
            var lastSignature: CellRenderSignature?

            init() {
                let view = NSHostingView(rootView: VirtualizedCardCellRoot.empty)
                view.sizingOptions = []
                view.translatesAutoresizingMaskIntoConstraints = true
                self.hostingView = view
            }
        }

        private static let overscanCards: Int = VirtualizedCardStripGeometry.defaultOverscanCards
        private static let maxRecycledPoolSize: Int = 4

        var parent: VirtualizedHorizontalCardStripView

        private weak var scrollView: VirtualizedCardScrollView?
        private weak var documentView: VirtualizedFlippedDocumentView?
        private var observerTokens: [NSObjectProtocol] = []

        private var activeCells: [Int64: CardCell] = [:]
        private var recycledPool: [CardCell] = []
        private var footerHostingView: NSHostingView<AnyView>?
        private var lastFooterSignature: FooterRenderSignature?

        private var lastVisibleRange: Range<Int> = 0 ..< 0
        private var lastContentWidth: CGFloat = 0
        private var lastViewportWidth: CGFloat = 0
        private var lastFirstItemId: Int64?
        private var lastItemCount: Int = 0
        private var lastIsRightToLeft: Bool = false
        private var hasAlignedInitialRTL: Bool = false
        private var lastItemRemovalRevision: Int = 0
        private var lastHandledScrollToTopToken: Int = 0
        private var lastHandledSelectionRequest: SelectionScrollRequest?
        private var lastLoadMoreRequestedCount: Int = -1
        private var isControllerSyncScheduled: Bool = false
        private var pendingLiveScrollReveal: Bool = false

        var activeCellCount: Int { activeCells.count }
        var recycledPoolCount: Int { recycledPool.count }

        init(parent: VirtualizedHorizontalCardStripView) {
            self.parent = parent
            self.lastItemRemovalRevision = parent.itemRemovalRevision
            self.lastHandledScrollToTopToken = parent.scrollToTopToken
            self.lastHandledSelectionRequest = parent.scrollToSelectionRequest
            self.lastIsRightToLeft = parent.layoutDirection == .rightToLeft
            super.init()
        }

        deinit {
            for token in observerTokens {
                NotificationCenter.default.removeObserver(token)
            }
        }

        fileprivate func attach(scrollView: VirtualizedCardScrollView, documentView: VirtualizedFlippedDocumentView) {
            clearObservers()
            self.scrollView = scrollView
            self.documentView = documentView

            let clipView = scrollView.contentView
            clipView.postsBoundsChangedNotifications = true
            clipView.postsFrameChangedNotifications = true
            documentView.postsFrameChangedNotifications = true

            let center = NotificationCenter.default
            observerTokens.append(
                center.addObserver(
                    forName: NSView.boundsDidChangeNotification,
                    object: clipView,
                    queue: nil
                ) { [weak self] _ in
                    self?.handleMainThreadNotification(liveScroll: false, syncCells: true)
                }
            )
            observerTokens.append(
                center.addObserver(
                    forName: NSView.frameDidChangeNotification,
                    object: clipView,
                    queue: nil
                ) { [weak self] _ in
                    self?.handleMainThreadNotification(liveScroll: false, syncCells: true)
                }
            )
            observerTokens.append(
                center.addObserver(
                    forName: NSScrollView.didLiveScrollNotification,
                    object: scrollView,
                    queue: nil
                ) { [weak self] _ in
                    self?.handleMainThreadNotification(liveScroll: true, syncCells: false)
                }
            )

            parent.scrollController.attach(scrollView: scrollView)
        }

        func handleScrollViewLayout() {
            updateDocumentFrameAndScrollPosition(isInitial: false)
            syncVisibleCells(forceContentRefresh: false, animateFrameShift: false)
            scheduleControllerSync(revealLiveScroll: false)
        }

        func applyUpdate(from newParent: VirtualizedHorizontalCardStripView, isInitial: Bool) {
            let previousScrollController = parent.scrollController
            let removalChanged = !isInitial && newParent.itemRemovalRevision != lastItemRemovalRevision
            let itemCountChanged = newParent.items.count != lastItemCount
            let hasMoreChanged = newParent.hasMore != parent.hasMore
            let isRTL = newParent.layoutDirection == .rightToLeft
            let rtlChanged = !isInitial && isRTL != lastIsRightToLeft

            parent = newParent
            lastItemRemovalRevision = newParent.itemRemovalRevision
            lastIsRightToLeft = isRTL

            if itemCountChanged || hasMoreChanged {
                lastLoadMoreRequestedCount = -1
            }

            if let scrollView, previousScrollController !== newParent.scrollController {
                newParent.scrollController.attach(scrollView: scrollView)
            }

            updateDocumentFrameAndScrollPosition(isInitial: isInitial || rtlChanged)

            if isInitial {
                lastHandledScrollToTopToken = newParent.scrollToTopToken
                lastHandledSelectionRequest = newParent.scrollToSelectionRequest
            } else {
                if newParent.scrollToTopToken != lastHandledScrollToTopToken {
                    lastHandledScrollToTopToken = newParent.scrollToTopToken
                    lastHandledSelectionRequest = newParent.scrollToSelectionRequest
                    newParent.scrollController.scrollToLeading(
                        isRightToLeft: isRTL,
                        animated: newParent.scrollToTopAnimated,
                        duration: 0.18
                    )
                } else if newParent.scrollToSelectionRequest != lastHandledSelectionRequest {
                    lastHandledSelectionRequest = newParent.scrollToSelectionRequest
                    if let request = newParent.scrollToSelectionRequest,
                       let targetIndex = newParent.items.firstIndex(where: { $0.id == request.pasteId })
                    {
                        newParent.scrollController.ensureCardVisible(
                            at: targetIndex,
                            cardSize: newParent.metrics.cardSize,
                            spacing: SearchWindowMetrics.padding,
                            animated: !newParent.reduceMotion,
                            isRightToLeft: isRTL
                        )
                    }
                }
            }

            syncVisibleCells(
                forceContentRefresh: true,
                animateFrameShift: removalChanged && !newParent.reduceMotion
            )
            scheduleControllerSync(revealLiveScroll: false)
        }

        func teardown() {
            clearObservers()
            for (_, cell) in activeCells {
                cell.hostingView.rootView = .empty
                cell.hostingView.removeFromSuperview()
                cell.lastSignature = nil
            }
            activeCells.removeAll(keepingCapacity: false)
            for cell in recycledPool {
                cell.hostingView.rootView = .empty
                cell.hostingView.removeFromSuperview()
                cell.lastSignature = nil
            }
            recycledPool.removeAll(keepingCapacity: false)
            footerHostingView?.removeFromSuperview()
            footerHostingView = nil
            lastFooterSignature = nil
            lastVisibleRange = 0 ..< 0
        }

        private func clearObservers() {
            for token in observerTokens {
                NotificationCenter.default.removeObserver(token)
            }
            observerTokens.removeAll()
        }

        private nonisolated func handleMainThreadNotification(liveScroll: Bool, syncCells: Bool) {
            if Thread.isMainThread {
                MainActor.assumeIsolated {
                    if syncCells {
                        self.syncVisibleCells(forceContentRefresh: false, animateFrameShift: false)
                    }
                    self.scheduleControllerSync(revealLiveScroll: liveScroll)
                }
            } else {
                DispatchQueue.main.async { [weak self] in
                    MainActor.assumeIsolated {
                        guard let self else { return }
                        if syncCells {
                            self.syncVisibleCells(forceContentRefresh: false, animateFrameShift: false)
                        }
                        self.scheduleControllerSync(revealLiveScroll: liveScroll)
                    }
                }
            }
        }

        private func scheduleControllerSync(revealLiveScroll: Bool) {
            if revealLiveScroll {
                pendingLiveScrollReveal = true
            }
            guard !isControllerSyncScheduled else { return }
            isControllerSyncScheduled = true
            DispatchQueue.main.async { [weak self] in
                MainActor.assumeIsolated {
                    guard let self else { return }
                    self.isControllerSyncScheduled = false
                    let shouldReveal = self.pendingLiveScrollReveal
                    self.pendingLiveScrollReveal = false
                    self.parent.scrollController.syncFromScrollView()
                    if shouldReveal {
                        self.parent.scrollController.revealForLiveScroll()
                    }
                }
            }
        }

        private func updateDocumentFrameAndScrollPosition(isInitial: Bool) {
            guard let scrollView, let documentView else { return }
            let geometry = VirtualizedCardStripGeometry(
                cardSize: parent.metrics.cardSize,
                spacing: SearchWindowMetrics.padding
            )
            let isRTL = parent.layoutDirection == .rightToLeft
            let clipView = scrollView.contentView
            let viewportWidth = clipView.bounds.width
            let targetContentWidth = geometry.contentWidth(
                itemCount: parent.items.count,
                hasMore: parent.hasMore
            )
            let documentWidth = max(targetContentWidth, viewportWidth)
            let documentHeight = max(
                parent.metrics.cardSize + SearchWindowMetrics.padding,
                clipView.bounds.height
            )

            let previousContentWidth = lastContentWidth
            let previousDocumentWidth = max(previousContentWidth, lastViewportWidth)
            let previousMaxOffset = max(0, previousDocumentWidth - lastViewportWidth)
            let wasAtRTLLeading = isRTL
                && hasAlignedInitialRTL
                && lastViewportWidth > 0
                && abs(clipView.bounds.origin.x - previousMaxOffset) <= 1.0
            let previousFirstItemId = lastFirstItemId
            let currentFirstItemId = parent.items.first?.id

            if abs(documentView.frame.width - documentWidth) > 0.25
                || abs(documentView.frame.height - documentHeight) > 0.25
            {
                documentView.frame = NSRect(x: 0, y: 0, width: documentWidth, height: documentHeight)
            }

            let maxOffset = max(0, documentWidth - viewportWidth)

            if isRTL {
                if viewportWidth > 0 && (!hasAlignedInitialRTL || isInitial || wasAtRTLLeading) {
                    hasAlignedInitialRTL = true
                    if abs(clipView.bounds.origin.x - maxOffset) > 0.25 {
                        clipView.scroll(to: NSPoint(x: maxOffset, y: 0))
                        scrollView.reflectScrolledClipView(clipView)
                    }
                } else if viewportWidth > 0,
                          previousContentWidth > 0,
                          targetContentWidth > previousContentWidth,
                          currentFirstItemId == previousFirstItemId
                {
                    let delta = targetContentWidth - previousContentWidth
                    let shiftedX = min(max(0, clipView.bounds.origin.x + delta), maxOffset)
                    clipView.scroll(to: NSPoint(x: shiftedX, y: 0))
                    scrollView.reflectScrolledClipView(clipView)
                } else if clipView.bounds.origin.x > maxOffset + 0.5 {
                    clipView.scroll(to: NSPoint(x: maxOffset, y: 0))
                    scrollView.reflectScrolledClipView(clipView)
                }
            } else {
                hasAlignedInitialRTL = false
                if clipView.bounds.origin.x > maxOffset + 0.5 || clipView.bounds.origin.x < 0 {
                    let clampedX = min(max(0, clipView.bounds.origin.x), maxOffset)
                    clipView.scroll(to: NSPoint(x: clampedX, y: 0))
                    scrollView.reflectScrolledClipView(clipView)
                }
            }

            lastContentWidth = targetContentWidth
            lastViewportWidth = viewportWidth
            lastFirstItemId = currentFirstItemId
            lastItemCount = parent.items.count
        }

        private func syncVisibleCells(forceContentRefresh: Bool, animateFrameShift: Bool) {
            guard let scrollView, let documentView else { return }
            let viewportWidth = scrollView.contentView.bounds.width
            guard viewportWidth > 0 else { return }

            let geometry = VirtualizedCardStripGeometry(
                cardSize: parent.metrics.cardSize,
                spacing: SearchWindowMetrics.padding
            )
            let isRTL = parent.layoutDirection == .rightToLeft
            let offsetX = max(0, scrollView.contentView.bounds.origin.x)
            let items = parent.items

            let visibleRange = geometry.visibleIndexRange(
                offsetX: offsetX,
                viewportWidth: viewportWidth,
                itemCount: items.count,
                hasMore: parent.hasMore,
                isRightToLeft: isRTL,
                overscan: Self.overscanCards
            )

            // Fast path during pure scrolling between card boundaries: zero SwiftUI work!
            if !forceContentRefresh
                && visibleRange == lastVisibleRange
                && abs(viewportWidth - lastViewportWidth) <= 0.25
            {
                updateFooterVisibility(
                    geometry: geometry,
                    offsetX: offsetX,
                    viewportWidth: viewportWidth,
                    isRTL: isRTL,
                    forceRefresh: false
                )
                checkAutoPaginationIfNeeded(
                    geometry: geometry,
                    offsetX: offsetX,
                    viewportWidth: viewportWidth,
                    isRTL: isRTL
                )
                return
            }

            lastVisibleRange = visibleRange
            lastViewportWidth = viewportWidth

            // Determine exact set of card IDs that should remain mounted right now.
            var desiredEntries: [(index: Int, card: PasteCardViewModel)] = []
            desiredEntries.reserveCapacity(visibleRange.count + 1)
            var desiredIds = Set<Int64>()
            desiredIds.reserveCapacity(visibleRange.count + 1)

            for idx in visibleRange {
                let card = items[idx]
                desiredEntries.append((idx, card))
                desiredIds.insert(card.id)
            }

            // Keep an actively edited card mounted even if it temporarily scrolls past overscan.
            if let editingId = parent.editingCardTitlePasteId,
               !desiredIds.contains(editingId),
               let editingIndex = items.firstIndex(where: { $0.id == editingId })
            {
                desiredEntries.append((editingIndex, items[editingIndex]))
                desiredIds.insert(editingId)
            }

            // 1. Retire off-screen / deleted cards first so their cells enter the recycle pool
            //    immediately and can be reused by newly entering cards on the same scroll step.
            var idsToRetire: [Int64] = []
            for id in activeCells.keys where !desiredIds.contains(id) {
                idsToRetire.append(id)
            }
            for id in idsToRetire {
                if let cell = activeCells.removeValue(forKey: id) {
                    retireCell(cell)
                }
            }

            // 2. Mount or update all desired visible cells.
            var framesToAnimate: [(NSView, NSRect)] = []
            for (index, card) in desiredEntries {
                let originX = geometry.cardOriginX(
                    at: index,
                    itemCount: items.count,
                    hasMore: parent.hasMore,
                    viewportWidth: viewportWidth,
                    isRightToLeft: isRTL
                )
                let targetFrame = NSRect(
                    x: originX,
                    y: 0,
                    width: parent.metrics.cardSize,
                    height: parent.metrics.cardSize
                )

                let cell: CardCell
                let isNewlyMounted: Bool
                if let existing = activeCells[card.id] {
                    cell = existing
                    isNewlyMounted = false
                } else {
                    cell = acquireCell()
                    activeCells[card.id] = cell
                    isNewlyMounted = true
                }

                if isNewlyMounted {
                    cell.hostingView.frame = targetFrame
                    if cell.hostingView.superview !== documentView {
                        documentView.addSubview(cell.hostingView)
                    }
                } else if cell.hostingView.frame != targetFrame {
                    if animateFrameShift {
                        framesToAnimate.append((cell.hostingView, targetFrame))
                    } else {
                        cell.hostingView.frame = targetFrame
                    }
                }

                let top9Index = index < 9 ? index : Int.max
                let signature = CellRenderSignature(
                    card: card,
                    top9Index: top9Index,
                    metrics: parent.metrics,
                    isSelected: parent.selectedPasteIds.contains(card.id),
                    showTop9: parent.showTop9Badges,
                    relativeTime: parent.relativeTimeLabels[card.id] ?? "",
                    syncProgress: parent.syncProgressByPasteId[card.id],
                    isDownloadingOriginal: parent.downloadingOriginalPasteIds.contains(card.id),
                    isEditingTitle: parent.editingCardTitlePasteId == card.id,
                    isSearchWindowVisible: parent.isSearchWindowVisible,
                    theme: parent.theme,
                    colorScheme: parent.colorScheme,
                    fontFamily: parent.fontFamily,
                    layoutDirection: parent.layoutDirection,
                    localeCode: parent.localeCode
                )

                if cell.lastSignature != signature {
                    cell.lastSignature = signature
                    cell.hostingView.rootView = VirtualizedCardCellRoot(
                        cardId: card.id,
                        content: AnyView(makeCardView(for: signature))
                    )
                }
            }

            if !framesToAnimate.isEmpty {
                NSAnimationContext.runAnimationGroup { context in
                    context.duration = 0.22
                    context.timingFunction = CAMediaTimingFunction(name: .easeOut)
                    for (view, frame) in framesToAnimate {
                        view.animator().frame = frame
                    }
                }
            }

            updateFooterVisibility(
                geometry: geometry,
                offsetX: offsetX,
                viewportWidth: viewportWidth,
                isRTL: isRTL,
                forceRefresh: forceContentRefresh
            )

            // 3. Trigger pagination asynchronously when remaining extent is within 1 viewport width.
            checkAutoPaginationIfNeeded(
                geometry: geometry,
                offsetX: offsetX,
                viewportWidth: viewportWidth,
                isRTL: isRTL
            )
        }

        private func checkAutoPaginationIfNeeded(
            geometry: VirtualizedCardStripGeometry,
            offsetX: CGFloat,
            viewportWidth: CGFloat,
            isRTL: Bool
        ) {
            let items = parent.items
            guard parent.hasMore,
                  !parent.isLoadingMore,
                  !items.isEmpty,
                  lastLoadMoreRequestedCount != items.count
            else { return }
            guard geometry.shouldTriggerPagination(
                offsetX: offsetX,
                viewportWidth: viewportWidth,
                itemCount: items.count,
                hasMore: parent.hasMore,
                isRightToLeft: isRTL
            ) else { return }

            lastLoadMoreRequestedCount = items.count
            let store = parent.store
            DispatchQueue.main.async {
                MainActor.assumeIsolated {
                    store.loadMoreIfNeeded()
                }
            }
        }

        private func updateFooterVisibility(
            geometry: VirtualizedCardStripGeometry,
            offsetX: CGFloat,
            viewportWidth: CGFloat,
            isRTL: Bool,
            forceRefresh: Bool
        ) {
            guard let documentView else { return }
            let visible = geometry.isFooterVisible(
                offsetX: offsetX,
                viewportWidth: viewportWidth,
                itemCount: parent.items.count,
                hasMore: parent.hasMore,
                isRightToLeft: isRTL,
                overscan: Self.overscanCards
            )

            guard visible else {
                if let footerHostingView {
                    footerHostingView.removeFromSuperview()
                    self.footerHostingView = nil
                    self.lastFooterSignature = nil
                }
                return
            }

            let footerFrame = NSRect(
                x: geometry.footerOriginX(
                    itemCount: parent.items.count,
                    hasMore: parent.hasMore,
                    viewportWidth: viewportWidth,
                    isRightToLeft: isRTL
                ),
                y: 0,
                width: parent.metrics.cardSize,
                height: parent.metrics.cardSize
            )

            let signature = FooterRenderSignature(
                isLoadingMore: parent.isLoadingMore,
                cardSize: parent.metrics.cardSize,
                theme: parent.theme,
                colorScheme: parent.colorScheme,
                layoutDirection: parent.layoutDirection
            )

            let footerView: NSHostingView<AnyView>
            if let existing = footerHostingView {
                footerView = existing
            } else {
                let created = NSHostingView(rootView: AnyView(Color.clear))
                created.sizingOptions = []
                created.translatesAutoresizingMaskIntoConstraints = true
                footerHostingView = created
                footerView = created
                documentView.addSubview(created)
            }

            if footerView.frame != footerFrame {
                footerView.frame = footerFrame
            }

            if forceRefresh || lastFooterSignature != signature {
                lastFooterSignature = signature
                let store = parent.store
                footerView.rootView = AnyView(
                    VirtualizedLoadMoreFooterView(
                        isLoadingMore: parent.isLoadingMore,
                        cardSize: parent.metrics.cardSize,
                        onLoadMore: {
                            store.loadMoreIfNeeded()
                        }
                    )
                    .environment(\.crossPasteTheme, parent.theme)
                    .environment(\.colorScheme, parent.colorScheme)
                    .environment(\.layoutDirection, parent.layoutDirection)
                )
            }
        }

        private func acquireCell() -> CardCell {
            if let reused = recycledPool.popLast() {
                return reused
            }
            return CardCell()
        }

        private func retireCell(_ cell: CardCell) {
            // Clear SwiftUI root first so `.onDisappear` and `dismantleNSView` run deterministically
            // and release all card bitmaps, decoders, and tracking areas immediately.
            cell.hostingView.rootView = .empty
            cell.hostingView.removeFromSuperview()
            cell.lastSignature = nil
            if recycledPool.count < Self.maxRecycledPoolSize {
                recycledPool.append(cell)
            }
        }

        private func makeCardView(for signature: CellRenderSignature) -> some View {
            let card = signature.card
            let cardId = card.id
            let store = parent.store
            let pluginsStore = parent.pluginsStore
            let localeStore = parent.localeStore

            return PasteCardRowView(
                card: card,
                index: signature.top9Index,
                metrics: signature.metrics,
                isSelected: signature.isSelected,
                showTop9: signature.showTop9,
                relativeTime: signature.relativeTime,
                syncProgress: signature.syncProgress,
                isDownloadingOriginal: signature.isDownloadingOriginal,
                isEditingTitle: signature.isEditingTitle,
                isSearchWindowVisible: signature.isSearchWindowVisible,
                localeStore: localeStore,
                tagsProvider: { store.tags },
                pasteTagsStateProvider: { store.pasteTagsState(for: cardId) },
                connectedDevicesProvider: { store.connectedDevices },
                pluginMenuItemsProvider: { pluginsStore.contributedMenuItems(for: card.kind) },
                onRequestLoadTags: {
                    store.loadPasteTagsIfNeeded(pasteId: cardId)
                },
                onObservePasteTagsChange: { handler in
                    let activeStore = store
                    let token = activeStore.observePasteTags(for: cardId, handler: handler)
                    return { [weak activeStore] in
                        activeStore?.removePasteTagsObserver(token)
                    }
                },
                onSelect: {
                    store.select(pasteId: cardId, isShiftPressed: false)
                    store.focusZone(.pasteList)
                },
                onSelectWithShift: { isShiftPressed in
                    store.select(pasteId: cardId, isShiftPressed: isShiftPressed)
                    store.focusZone(.pasteList)
                },
                onDoubleTap: { [weak self] in
                    self?.parent.onSelectPaste(cardId, .default)
                },
                onCopy: {
                    store.copyPaste(pasteId: cardId)
                },
                onCut: {
                    store.cutPaste(pasteId: cardId)
                },
                onPaste: { [weak self] mode in
                    self?.parent.onSelectPaste(cardId, mode)
                },
                onOpen: {
                    store.openPasteItem(card)
                },
                onEdit: { [weak self] in
                    guard let self else { return }
                    let resolvedIndex = self.parent.store.items.firstIndex(where: { $0.id == cardId })
                    let centerX = resolvedIndex.flatMap { idx in
                        self.parent.scrollController.cardCenterX(
                            at: idx,
                            cardSize: self.parent.metrics.cardSize,
                            spacing: SearchWindowMetrics.padding,
                            isRightToLeft: self.parent.localeStore.swiftUILayoutDirection == .rightToLeft
                        )
                    }
                    self.parent.onEditPaste(cardId, centerX)
                },
                onOpenDetail: {
                    store.openDetail(pasteId: cardId)
                },
                onBeginTitleEdit: {
                    store.editingCardTitlePasteId = cardId
                },
                onEndTitleEdit: {
                    if store.editingCardTitlePasteId == cardId {
                        store.editingCardTitlePasteId = nil
                    }
                },
                onCommitTitle: { newTitle, completion in
                    store.updatePasteTitle(
                        pasteId: cardId,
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
                        pasteId: cardId,
                        actionId: actionId
                    )
                },
                onToggleTag: { tagId in
                    store.togglePasteTag(pasteId: cardId, tagId: tagId)
                },
                onRetryLoadTags: {
                    store.loadPasteTagsIfNeeded(pasteId: cardId, forceRetry: true)
                },
                onSyncToDevice: { device in
                    store.syncPasteToDevice(pasteId: cardId, device: device)
                },
                onDownloadOriginal: {
                    store.downloadCloudOriginalImage(pasteId: cardId)
                },
                onLoadDetailForDragAsync: { completion in
                    store.loadDetailForDragAsync(pasteId: cardId, completion: completion)
                },
                onDelete: {
                    store.deletePaste(pasteId: cardId)
                }
            )
            .environment(\.crossPasteTheme, signature.theme)
            .environment(\.crossPasteFontFamily, signature.fontFamily)
            .environment(\.colorScheme, signature.colorScheme)
            .environment(\.layoutDirection, signature.layoutDirection)
        }
    }
}
