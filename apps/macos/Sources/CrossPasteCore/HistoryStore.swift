import AppKit
import CrossPasteFFI
import Foundation

/// Thread-safe cancellation token checked between background page reads and before applying results.
final class CancellationToken: @unchecked Sendable {
    private let lock = NSLock()
    private var cancelled = false

    var isCancelled: Bool {
        lock.lock()
        defer { lock.unlock() }
        return cancelled
    }

    func cancel() {
        lock.lock()
        cancelled = true
        lock.unlock()
    }
}

private struct TailRefreshRequest: Sendable {
    let firstPageItems: [PasteCardViewModel]
    let initialCursor: HistoryCursor
    let targetExtraCount: Int
    let generation: UInt64
    let revision: UInt64
    let searchText: String
    let kindFilter: [PasteKind]
    let tagId: Int64?
    let subscriptionEpoch: UInt64
}

/// Coalesces rapid tail-refresh requests on a dedicated background queue so at most one pending
/// refresh is retained, and cancels superseded work between individual page reads.
private final class TailRefreshExecutor: @unchecked Sendable {
    private let queue = DispatchQueue(label: "com.crosspaste.macos.history-tail-refresh", qos: .userInitiated)
    private let lock = NSLock()
    private var activeToken: CancellationToken?
    private var pendingWork: (request: TailRefreshRequest, host: AppHostProtocol, pageLimit: UInt32, token: CancellationToken, completion: @MainActor (TailRefreshRequest, CancellationToken, Bool, [PasteCardViewModel], HistoryCursor?, Bool) -> Void)?
    private var isRunning = false

    func cancelAll() {
        lock.lock()
        activeToken?.cancel()
        activeToken = nil
        pendingWork?.token.cancel()
        pendingWork = nil
        lock.unlock()
    }

    func enqueue(
        request: TailRefreshRequest,
        host: AppHostProtocol,
        pageLimit: UInt32,
        completion: @escaping @MainActor (TailRefreshRequest, CancellationToken, Bool, [PasteCardViewModel], HistoryCursor?, Bool) -> Void
    ) {
        let token = CancellationToken()
        let shouldStart: Bool = {
            lock.lock()
            defer { lock.unlock() }
            // Cancel any running or pending obsolete refresh immediately.
            activeToken?.cancel()
            pendingWork?.token.cancel()
            pendingWork = (request, host, pageLimit, token, completion)
            if isRunning {
                return false
            }
            isRunning = true
            return true
        }()

        if shouldStart {
            queue.async { [weak self] in
                self?.drainLoop()
            }
        }
    }

    private func drainLoop() {
        while true {
            let next: (request: TailRefreshRequest, host: AppHostProtocol, pageLimit: UInt32, token: CancellationToken, completion: @MainActor (TailRefreshRequest, CancellationToken, Bool, [PasteCardViewModel], HistoryCursor?, Bool) -> Void)? = {
                lock.lock()
                defer { lock.unlock() }
                guard let work = pendingWork else {
                    isRunning = false
                    activeToken = nil
                    return nil
                }
                pendingWork = nil
                activeToken = work.token
                return work
            }()

            guard let work = next else { return }
            if work.token.isCancelled { continue }

            var collected: [PasteCardViewModel] = []
            var cursor: HistoryCursor? = work.request.initialCursor
            var more = true
            var succeeded = true

            while collected.count < work.request.targetExtraCount, let currentCursor = cursor {
                if work.token.isCancelled {
                    break
                }
                let remaining = work.request.targetExtraCount - collected.count
                let limit = min(work.pageLimit, UInt32(remaining))
                let query = HistoryQuery(
                    generation: work.request.generation,
                    searchText: work.request.searchText,
                    kindFilter: work.request.kindFilter,
                    localOnly: nil,
                    tagId: work.request.tagId,
                    limit: max(1, limit),
                    after: currentCursor
                )
                guard let page = try? work.host.queryHistoryPage(query: query) else {
                    succeeded = false
                    break
                }
                if work.token.isCancelled {
                    break
                }
                collected.append(contentsOf: page.items)
                cursor = page.nextCursor
                more = page.hasMore && page.nextCursor != nil
                if page.items.isEmpty || !more {
                    break
                }
            }

            if work.token.isCancelled {
                continue
            }

            let finalCollected = collected
            let finalCursor = cursor
            let finalMore = more
            let finalSucceeded = succeeded
            Task { @MainActor in
                work.completion(work.request, work.token, finalSucceeded, finalCollected, finalCursor, finalMore)
            }
        }
    }
}

/// Load state of the tag memberships for a single paste card's context menu.
public enum PasteTagsLoadState: Equatable, Sendable {
    case loading
    case loaded(Set<Int64>)
    case failed
}

/// Draft state for an inline new tag chip being created in the tag bar,
/// matching Kotlin `SearchTagsView` (`newTag`) + `PasteTag.createDefaultPasteTag`.
public struct DraftNewTag: Equatable, Sendable {
    public let name: String
    public let color: Int64
    public let sortOrder: Int64

    public init(name: String, color: Int64, sortOrder: Int64) {
        self.name = name
        self.color = color
        self.sortOrder = sortOrder
    }
}

/// Target for the native macOS color picker sheet when editing a `Color` paste item.
public struct ColorEditTarget: Identifiable, Equatable, Sendable {
    public let pasteId: Int64
    public let initialArgb: Int32

    public var id: Int64 { pasteId }

    public init(pasteId: Int64, initialArgb: Int32) {
        self.pasteId = pasteId
        self.initialArgb = initialArgb
    }
}

/// Explicit request to scroll a card into view following user keyboard/pointer navigation
/// (kept separate from passive snapshot selection reconciliation so deleting a card never
/// forces the horizontal strip to jump back to the beginning).
public struct SelectionScrollRequest: Equatable, Sendable {
    public let token: Int
    public let pasteId: Int64

    public init(token: Int, pasteId: Int64) {
        self.token = token
        self.pasteId = pasteId
    }
}

/// Main-actor view model for the floating clipboard history panel.
@MainActor
public final class HistoryStore: ObservableObject {
    public nonisolated static let defaultPageSize: UInt32 = 50

    @Published public var searchText: String = ""
    @Published public private(set) var selectedKind: PasteKind?
    @Published public private(set) var selectedTagId: Int64?
    @Published public private(set) var tags: [PasteTagViewModel] = []
    /// Cached per-paste tag memberships read lazily by card context menus (intentionally NOT
    /// `@Published` so loading tag memberships never invalidates `HistoryPanelView` during scrolling).
    public private(set) var pasteTagIdsByPasteId: [Int64: Set<Int64>] = [:]
    public private(set) var failedPasteTagLoads: Set<Int64> = []
    @Published public private(set) var relativeTimeLabels: [Int64: String] = [:]
    @Published public private(set) var syncProgressByPasteId: [Int64: Float] = [:]
    @Published public var activeDetail: PasteDetailViewModel?
    @Published public var activeColorEdit: ColorEditTarget?
    @Published public private(set) var isLoadingDetail: Bool = false
    @Published public var showTop9Badges: Bool = false
    @Published public private(set) var searchWindowHeight: CGFloat = SearchWindowMetrics.defaultHeight
    @Published public private(set) var uiFontFamily: String?
    @Published public private(set) var themeMode: ThemeMode = .system

    /// Invoked when an `Open`/`Edit` card action hands off to an external OS application (browser,
    /// Finder, Preview, TextEdit) so the floating search window hides cleanly.
    public var onRequestHideForExternalOpen: (() -> Void)?
    /// Optional toast sink (wired to `NotificationStore` by `FloatingPanelController`).
    public var onPushNotification: ((String, NotificationMessageType) -> Void)?

    public func updateSearchWindowHeight(_ height: CGFloat) {
        searchWindowHeight = SearchWindowMetrics.clampHeight(height)
    }

    public func updateUIFontURI(_ uri: String) {
        let next = CrossPasteFontResolver.familyName(fromURI: uri)
        if uiFontFamily != next {
            uiFontFamily = next
        }
    }

    public func updateThemeMode(_ mode: ThemeMode) {
        if themeMode != mode {
            themeMode = mode
        }
    }
    @Published public private(set) var items: [PasteCardViewModel] = []
    @Published public private(set) var selectedPasteId: Int64?
    /// Ordered multi-selection of paste IDs matching Kotlin `PasteSelectionViewModel._selectedIds`.
    /// Empty means no selection (or falls back to the first row when `items` is non-empty).
    @Published public private(set) var selectedPasteIds: [Int64] = []
    @Published public private(set) var hasMore: Bool = false
    @Published public private(set) var isLoadingMore: Bool = false
    @Published public private(set) var isSubscribed: Bool = false
    @Published public private(set) var syncStatus: SyncStatus?
    @Published public var bannerMessage: String?
    @Published public private(set) var displayedGeneration: UInt64 = 0

    // 5-zone focus navigation, pending cut undo, connected devices, and scroll-to-start trigger.
    @Published public var focusedZone: SearchFocusZone = .pasteList
    @Published public var isTypeMenuOpen: Bool = false
    @Published public var highlightedTypeIndex: Int = 0
    @Published public var highlightedTagIndex: Int = 0
    @Published public var isSearchCaretAtEnd: Bool = true
    @Published public private(set) var pendingCutPasteId: Int64?
    @Published public private(set) var connectedDevices: [ConnectedDeviceViewModel] = []
    @Published public private(set) var scrollToTopToken: Int = 0
    @Published public private(set) var scrollToSelectionRequest: SelectionScrollRequest?
    @Published public private(set) var itemRemovalRevision: Int = 0
    @Published public var editingCardTitlePasteId: Int64?
    @Published public var draftNewTag: DraftNewTag?
    @Published public var editingTagId: Int64?

    public var isEditingTag: Bool {
        draftNewTag != nil || editingTagId != nil
    }

    public nonisolated static let cutUndoDelayMs: Int64 = 60_000

    public private(set) var currentGeneration: UInt64 = 0
    public private(set) var lastAppliedRevision: UInt64 = 0

    /// True only once the displayed snapshot matches the latest submitted query generation.
    /// Paste actions are gated on this so stale rows from a previous query cannot be pasted.
    public var isSnapshotCurrent: Bool {
        currentGeneration > 0 && displayedGeneration == currentGeneration
    }

    private let pageSize: UInt32
    /// Dedicated fast control queue for `subscribeHistory` and `setQuery` so search/reopen never
    /// blocks behind multi-page tail refreshes, detail reads, or tag/paste mutations.
    private let controlQueue = DispatchQueue(label: "com.crosspaste.macos.history-control", qos: .userInitiated)
    /// Dedicated queue for user-initiated `loadMoreIfNeeded` page reads.
    private let loadMoreQueue = DispatchQueue(label: "com.crosspaste.macos.history-load-more", qos: .userInitiated)
    /// Concurrent queue for on-demand detail reads and paste actions so slow reads never
    /// stall search or re-subscription.
    private let actionQueue = DispatchQueue(
        label: "com.crosspaste.macos.history-actions",
        qos: .userInitiated,
        attributes: .concurrent
    )
    /// Serial queue shared with `PasteActionController` for clipboard writes (`copyPaste`,
    /// `cutPaste`) so a user copy/cut cannot race ahead of an already-started FFI write from a
    /// cancelled sequential paste batch and get overwritten afterward.
    private let clipboardWriteQueue: DispatchQueue
    /// Serial queue for tag list reads and mutations so tag snapshots always publish in order.
    private let tagQueue = DispatchQueue(label: "com.crosspaste.macos.history-tags", qos: .userInitiated)
    private let tailRefreshExecutor = TailRefreshExecutor()

    public let localeStore: LocaleStore
    private var host: AppHostProtocol?
    private var subscriptionHandle: SubscriptionHandleProtocol?
    private var listenerBridge: HistoryListenerBridge?
    private var syncProgressSubscriptionHandle: SyncProgressSubscriptionHandleProtocol?
    private var syncProgressListenerBridge: SyncProgressListenerBridge?
    private var lastAppliedSyncProgressRevision: UInt64 = 0
    private var subscriptionEpoch: UInt64 = 0
    private var extraPagesItems: [PasteCardViewModel] = []
    private var nextCursor: HistoryCursor?
    private var isRefreshingTail: Bool = false
    private var pendingLoadMore: Bool = false
    private var tailRefreshRetryRequest: TailRefreshRequest?
    private var relativeTimeTimer: Timer?
    private var connectedDevicesTimer: Timer?
    private var pendingCutTimer: Timer?
    private var detailRequestToken: UInt64 = 0
    private var pendingDetailPasteId: Int64?
    private var tagListVersion: UInt64 = 0
    private var lastAppliedTagVersion: UInt64 = 0
    private var committedTagToggleVersion: UInt64 = 0
    private var latestCommittedPasteTags: [Int64: (version: UInt64, tagIds: [Int64])] = [:]
    private var inFlightPasteTagLoads: Set<Int64> = []
    private var pasteTagsObservers: [UUID: (pasteId: Int64, handler: @MainActor (PasteTagsLoadState) -> Void)] = [:]
    private var nextSelectionScrollToken: Int = 0

    public init(
        pageSize: UInt32 = HistoryStore.defaultPageSize,
        localeStore: LocaleStore? = nil,
        clipboardWriteQueue: DispatchQueue = ClipboardWriteQueue.shared
    ) {
        self.localeStore = localeStore ?? LocaleStore()
        self.pageSize = pageSize
        self.clipboardWriteQueue = clipboardWriteQueue
    }

    public var selectedIndex: Int? {
        guard let selectedPasteId else { return nil }
        return items.firstIndex(where: { $0.id == selectedPasteId })
    }

    /// Ordered indices of the currently selected cards in `items`, matching Kotlin
    /// `PasteSelectionViewModel.selectedIndexes` (falls back to `[0]` when `items` is non-empty).
    public var selectedIndices: [Int] {
        guard !items.isEmpty else { return [] }
        let resolved = selectedPasteIds.compactMap { id in
            items.firstIndex(where: { $0.id == id })
        }
        return resolved.isEmpty ? [0] : resolved
    }

    /// Ordered selected cards to paste on Enter / QuickPasteView, matching Kotlin
    /// `PasteSelectionViewModel.currentPasteDataList`.
    public var selectedCards: [PasteCardViewModel] {
        guard isSnapshotCurrent, !items.isEmpty else { return [] }
        let byId = Dictionary(uniqueKeysWithValues: items.map { ($0.id, $0) })
        let resolved = selectedPasteIds.compactMap { byId[$0] }
        if !resolved.isEmpty {
            return resolved
        }
        return items.first.map { [$0] } ?? []
    }

    public var selectedCard: PasteCardViewModel? {
        selectedCards.first
    }

    public func isCardSelected(_ pasteId: Int64) -> Bool {
        if !selectedPasteIds.isEmpty {
            return selectedPasteIds.contains(pasteId)
        }
        return items.first?.id == pasteId
    }

    public func updateSyncStatus(_ status: SyncStatus) {
        syncStatus = status
    }

    /// Returns the active file/image sync transfer fraction (`0.0...1.0`) for `pasteId`, if any.
    public func syncProgress(for pasteId: Int64) -> Float? {
        syncProgressByPasteId[pasteId]
    }

    public func activateSubscription(host: AppHostProtocol) {
        deactivateSubscription()

        self.host = host
        self.searchWindowHeight = CGFloat(host.searchWindowHeight())
        isSubscribed = true
        showTop9Badges = false
        bannerMessage = nil
        extraPagesItems = []
        nextCursor = nil
        isLoadingMore = false
        isRefreshingTail = false
        pendingLoadMore = false
        tailRefreshRetryRequest = nil
        lastAppliedTagVersion = 0
        lastAppliedSyncProgressRevision = 0
        syncProgressByPasteId = [:]
        startRelativeTimeTimer()
        startConnectedDevicesTimer()
        refreshTags()
        refreshConnectedDevices()

        currentGeneration &+= 1
        let generation = currentGeneration
        let epoch = subscriptionEpoch
        lastAppliedRevision = 0
        let initialQuery = makeQuery(generation: generation, after: nil)

        let bridge = HistoryListenerBridge { [weak self] snapshot in
            self?.applySnapshot(snapshot)
        }
        listenerBridge = bridge

        let progressBridge = SyncProgressListenerBridge { [weak self] snapshot in
            self?.applySyncProgressSnapshot(snapshot)
        }
        syncProgressListenerBridge = progressBridge

        controlQueue.async { [weak self] in
            if let progressHandle = try? host.subscribeSyncProgress(listener: progressBridge) {
                Task { @MainActor [weak self] in
                    guard let self else {
                        progressHandle.cancel()
                        return
                    }
                    guard self.isSubscribed,
                          self.subscriptionEpoch == epoch,
                          self.syncProgressListenerBridge === progressBridge
                    else {
                        progressHandle.cancel()
                        return
                    }
                    self.syncProgressSubscriptionHandle = progressHandle
                }
            }

            do {
                let handle = try host.subscribeHistory(initialQuery: initialQuery, listener: bridge)
                Task { @MainActor [weak self] in
                    guard let self else {
                        handle.cancel()
                        return
                    }
                    // If the panel was closed before subscribeHistory returned, cancel immediately.
                    guard self.isSubscribed, self.subscriptionEpoch == epoch, self.listenerBridge === bridge else {
                        handle.cancel()
                        return
                    }
                    self.subscriptionHandle = handle
                    // If the user already typed a newer query while subscribe was starting, push it.
                    if self.currentGeneration != generation {
                        let latestQuery = self.makeQuery(generation: self.currentGeneration, after: nil)
                        self.controlQueue.async {
                            handle.setQuery(query: latestQuery)
                        }
                    }
                }
            } catch let error as CrossPasteError {
                Task { @MainActor [weak self] in
                    guard let self, self.isSubscribed, self.subscriptionEpoch == epoch else { return }
                    self.bannerMessage = AppLifecycleController.describe(error)
                }
            } catch {
                Task { @MainActor [weak self] in
                    guard let self, self.isSubscribed, self.subscriptionEpoch == epoch else { return }
                    self.bannerMessage = error.localizedDescription
                }
            }
        }
    }

    public func deactivateSubscription() {
        subscriptionEpoch &+= 1
        isSubscribed = false
        showTop9Badges = false
        isTypeMenuOpen = false
        editingCardTitlePasteId = nil
        draftNewTag = nil
        editingTagId = nil
        closeColorPicker()
        closeDetail()
        isLoadingMore = false
        isRefreshingTail = false
        pendingLoadMore = false
        tailRefreshRetryRequest = nil
        lastAppliedTagVersion = 0
        lastAppliedSyncProgressRevision = 0
        syncProgressByPasteId = [:]
        pasteTagIdsByPasteId = [:]
        failedPasteTagLoads = []
        inFlightPasteTagLoads = []
        pasteTagsObservers.removeAll()
        stopRelativeTimeTimer()
        stopConnectedDevicesTimer()
        tailRefreshExecutor.cancelAll()
        listenerBridge?.invalidate()
        listenerBridge = nil
        subscriptionHandle?.cancel()
        subscriptionHandle = nil
        syncProgressListenerBridge?.invalidate()
        syncProgressListenerBridge = nil
        syncProgressSubscriptionHandle?.cancel()
        syncProgressSubscriptionHandle = nil
    }

    func applySyncProgressSnapshot(_ snapshot: SyncProgressSnapshot) {
        guard isSubscribed else { return }
        guard snapshot.revision > lastAppliedSyncProgressRevision else { return }
        lastAppliedSyncProgressRevision = snapshot.revision
        var next: [Int64: Float] = [:]
        next.reserveCapacity(snapshot.items.count)
        for item in snapshot.items {
            next[item.pasteId] = PasteProgressBarMetrics.clampedFraction(item.progress)
        }
        if syncProgressByPasteId != next {
            syncProgressByPasteId = next
        }
    }

    public func updateSearchText(_ newText: String) {
        guard newText != searchText else { return }
        searchText = newText
        submitCurrentQuery()
    }

    public func clearSearch() {
        updateSearchText("")
    }

    public func selectKind(_ kind: PasteKind?) {
        guard kind != selectedKind else { return }
        selectedKind = kind
        submitCurrentQuery()
    }

    public func toggleTagFilter(_ tagId: Int64) {
        selectedTagId = (selectedTagId == tagId) ? nil : tagId
        submitCurrentQuery()
    }

    public func clearFilters() {
        let changed = !searchText.isEmpty || selectedKind != nil || selectedTagId != nil
        searchText = ""
        selectedKind = nil
        selectedTagId = nil
        if changed {
            submitCurrentQuery()
        }
    }

    /// Resets search text, type filter, tag filter, focus zone, scroll position, and selection
    /// on window open, matching Kotlin `SideSearchInputView` (`resetSearch()`).
    public func resetSearch() {
        let hadFilters = !searchText.isEmpty || selectedKind != nil || selectedTagId != nil
        searchText = ""
        selectedKind = nil
        selectedTagId = nil
        isSearchCaretAtEnd = true
        focusedZone = .pasteList
        isTypeMenuOpen = false
        editingCardTitlePasteId = nil
        draftNewTag = nil
        editingTagId = nil
        scrollToTopToken &+= 1
        if hadFilters || !isSubscribed {
            // Clear selection so the first snapshot of the unfiltered query selects index 0
            // instead of preserving an item ID left over from the previous filtered snapshot.
            applySelectedIds([])
            if hadFilters && isSubscribed {
                submitCurrentQuery()
            }
        } else {
            applySelectedIds(items.first.map { [$0.id] } ?? [])
        }
    }

    public func scrollToStart() {
        if let first = items.first {
            applySelectedIds([first.id])
        }
        scrollToTopToken &+= 1
    }

    // MARK: - 5-Zone Focus Helpers

    public func focusZone(_ zone: SearchFocusZone, tagBarAtEnd: Bool = false) {
        if zone != .typeFilter {
            isTypeMenuOpen = false
        }
        focusedZone = zone
        if zone == .tagBar {
            highlightedTagIndex = tagBarAtEnd ? tags.count : 0
        } else if zone == .typeFilter {
            highlightedTypeIndex = SearchWindowMetrics.filterTypeChoices.firstIndex(of: selectedKind) ?? 0
        }
    }

    public func openTypeMenu() {
        highlightedTypeIndex = SearchWindowMetrics.filterTypeChoices.firstIndex(of: selectedKind) ?? 0
        isTypeMenuOpen = true
        focusedZone = .typeFilter
    }

    public func closeTypeMenu() {
        isTypeMenuOpen = false
    }

    public func moveHighlightedType(delta: Int) {
        let count = SearchWindowMetrics.filterTypeChoices.count
        guard count > 0 else { return }
        highlightedTypeIndex = (highlightedTypeIndex + delta + count) % count
    }

    public func confirmHighlightedType() {
        let choices = SearchWindowMetrics.filterTypeChoices
        guard choices.indices.contains(highlightedTypeIndex) else { return }
        selectKind(choices[highlightedTypeIndex])
        isTypeMenuOpen = false
    }

    public func moveHighlightedTag(delta: Int) {
        let maxIndex = tags.count // tags.count is the trailing "+" AddTagChip
        let next = highlightedTagIndex + delta
        if next < 0 {
            focusZone(.typeFilter)
        } else if next > maxIndex {
            focusZone(.settings)
        } else {
            highlightedTagIndex = next
        }
    }

    public func activateHighlightedTag() {
        if highlightedTagIndex < tags.count {
            toggleTagFilter(tags[highlightedTagIndex].id)
        } else {
            startCreatingTag()
        }
    }

    /// Starts inline creation of a new tag chip at the end of the tag bar,
    /// matching Kotlin `SearchTagsView.startNewTag()`.
    public func startCreatingTag() {
        isTypeMenuOpen = false
        if focusedZone == .searchInput {
            focusedZone = .tagBar
        }
        let maxSortOrder = tags.map(\.sortOrder).max() ?? 0
        let nextSortOrder = maxSortOrder + 1
        let color = SearchWindowMetrics.defaultTagColor(forNextSortOrder: maxSortOrder)
        editingTagId = nil
        draftNewTag = DraftNewTag(
            name: SearchWindowMetrics.defaultNewTagName,
            color: color,
            sortOrder: nextSortOrder
        )
    }

    /// Starts inline renaming of an existing tag chip, matching Kotlin `PasteTagScope.startEditing()`.
    public func startEditingTag(_ tagId: Int64) {
        guard tags.contains(where: { $0.id == tagId }) else { return }
        isTypeMenuOpen = false
        if focusedZone == .searchInput {
            focusedZone = .tagBar
        }
        draftNewTag = nil
        editingTagId = tagId
    }

    /// Cancels any in-progress inline tag creation or rename without mutating persisted tags.
    public func cancelTagEditing(restorePasteListFocus: Bool = true) {
        draftNewTag = nil
        editingTagId = nil
        if restorePasteListFocus {
            focusZone(.pasteList)
        }
    }

    /// Commits an inline new tag chip, matching Kotlin `NewTagChip.onSubmit`:
    /// non-blank names create the tag; blank names cancel without creating.
    public func commitNewTag(name: String) {
        guard let draft = draftNewTag else { return }
        draftNewTag = nil
        editingTagId = nil
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        if !trimmed.isEmpty {
            createTag(name: trimmed, color: draft.color)
        }
        focusZone(.pasteList)
    }

    /// Commits an inline rename of an existing tag chip, matching Kotlin `SearchTagItem.onSubmitName`:
    /// blank names delete the tag; non-blank names rename it.
    public func commitTagRename(tagId: Int64, name: String) {
        guard editingTagId == tagId else { return }
        editingTagId = nil
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        if trimmed.isEmpty {
            deleteTag(tagId: tagId)
        } else {
            renameTag(tagId: tagId, name: trimmed)
        }
        focusZone(.pasteList)
    }

    public func reorderTags(orderedIds: [Int64]) {
        guard isSubscribed, !orderedIds.isEmpty, let host else { return }
        // Optimistically update local order immediately.
        let byId = Dictionary(uniqueKeysWithValues: tags.map { ($0.id, $0) })
        let reordered = orderedIds.compactMap { byId[$0] }
        if reordered.count == tags.count {
            tags = reordered
        }
        let epoch = subscriptionEpoch
        tagListVersion &+= 1
        let version = tagListVersion
        tagQueue.async { [weak self] in
            do {
                try host.reorderTags(orderedIds: orderedIds)
                let fetched = try host.listTags()
                Task { @MainActor [weak self] in
                    guard let self,
                          self.isSubscribed,
                          self.subscriptionEpoch == epoch,
                          version >= self.lastAppliedTagVersion
                    else {
                        return
                    }
                    self.lastAppliedTagVersion = version
                    self.applyTags(fetched)
                }
            } catch let error as CrossPasteError {
                Task { @MainActor [weak self] in
                    guard let self, self.isSubscribed, self.subscriptionEpoch == epoch else { return }
                    self.bannerMessage = AppLifecycleController.describe(error)
                    self.refreshTags()
                }
            } catch {
                Task { @MainActor [weak self] in
                    guard let self, self.isSubscribed, self.subscriptionEpoch == epoch else { return }
                    self.bannerMessage = error.localizedDescription
                    self.refreshTags()
                }
            }
        }
    }

    public func refreshTags() {
        guard isSubscribed, let host else { return }
        let epoch = subscriptionEpoch
        tagListVersion &+= 1
        let version = tagListVersion
        tagQueue.async { [weak self] in
            guard let fetched = try? host.listTags() else { return }
            Task { @MainActor [weak self] in
                guard let self,
                      self.isSubscribed,
                      self.subscriptionEpoch == epoch,
                      version >= self.lastAppliedTagVersion
                else {
                    return
                }
                self.lastAppliedTagVersion = version
                self.applyTags(fetched)
            }
        }
    }

    public func createTag(name: String, color: Int64) {
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard isSubscribed, !trimmed.isEmpty, let host else { return }
        let epoch = subscriptionEpoch
        tagListVersion &+= 1
        let version = tagListVersion
        tagQueue.async { [weak self] in
            do {
                _ = try host.createTag(name: trimmed, color: color)
                let fetched = try host.listTags()
                Task { @MainActor [weak self] in
                    guard let self,
                          self.isSubscribed,
                          self.subscriptionEpoch == epoch,
                          version >= self.lastAppliedTagVersion
                    else {
                        return
                    }
                    self.lastAppliedTagVersion = version
                    self.applyTags(fetched)
                }
            } catch let error as CrossPasteError {
                Task { @MainActor [weak self] in
                    guard let self, self.isSubscribed, self.subscriptionEpoch == epoch else { return }
                    self.bannerMessage = AppLifecycleController.describe(error)
                }
            } catch {
                Task { @MainActor [weak self] in
                    guard let self, self.isSubscribed, self.subscriptionEpoch == epoch else { return }
                    self.bannerMessage = error.localizedDescription
                }
            }
        }
    }

    public func renameTag(tagId: Int64, name: String) {
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard isSubscribed, !trimmed.isEmpty, let host else { return }
        let epoch = subscriptionEpoch
        tagListVersion &+= 1
        let version = tagListVersion
        tagQueue.async { [weak self] in
            do {
                try host.renameTag(tagId: tagId, name: trimmed)
                let fetched = try host.listTags()
                Task { @MainActor [weak self] in
                    guard let self,
                          self.isSubscribed,
                          self.subscriptionEpoch == epoch,
                          version >= self.lastAppliedTagVersion
                    else {
                        return
                    }
                    self.lastAppliedTagVersion = version
                    self.applyTags(fetched)
                }
            } catch let error as CrossPasteError {
                Task { @MainActor [weak self] in
                    guard let self, self.isSubscribed, self.subscriptionEpoch == epoch else { return }
                    self.bannerMessage = AppLifecycleController.describe(error)
                }
            } catch {
                Task { @MainActor [weak self] in
                    guard let self, self.isSubscribed, self.subscriptionEpoch == epoch else { return }
                    self.bannerMessage = error.localizedDescription
                }
            }
        }
    }

    public func updateTagColor(tagId: Int64, color: Int64) {
        guard isSubscribed, let host else { return }
        let epoch = subscriptionEpoch
        tagListVersion &+= 1
        let version = tagListVersion
        tagQueue.async { [weak self] in
            do {
                try host.updateTagColor(tagId: tagId, color: color)
                let fetched = try host.listTags()
                Task { @MainActor [weak self] in
                    guard let self,
                          self.isSubscribed,
                          self.subscriptionEpoch == epoch,
                          version >= self.lastAppliedTagVersion
                    else {
                        return
                    }
                    self.lastAppliedTagVersion = version
                    self.applyTags(fetched)
                }
            } catch let error as CrossPasteError {
                Task { @MainActor [weak self] in
                    guard let self, self.isSubscribed, self.subscriptionEpoch == epoch else { return }
                    self.bannerMessage = AppLifecycleController.describe(error)
                }
            } catch {
                Task { @MainActor [weak self] in
                    guard let self, self.isSubscribed, self.subscriptionEpoch == epoch else { return }
                    self.bannerMessage = error.localizedDescription
                }
            }
        }
    }

    public func deleteTag(tagId: Int64) {
        guard isSubscribed, let host else { return }
        let epoch = subscriptionEpoch
        tagListVersion &+= 1
        let version = tagListVersion
        tagQueue.async { [weak self] in
            do {
                try host.deleteTag(tagId: tagId)
                let fetched = try host.listTags()
                Task { @MainActor [weak self] in
                    guard let self,
                          self.isSubscribed,
                          self.subscriptionEpoch == epoch,
                          version >= self.lastAppliedTagVersion
                    else {
                        return
                    }
                    self.lastAppliedTagVersion = version
                    self.applyTags(fetched)
                    self.latestCommittedPasteTags = self.latestCommittedPasteTags.mapValues { entry in
                        (entry.version, entry.tagIds.filter { $0 != tagId })
                    }
                    self.pasteTagIdsByPasteId = self.pasteTagIdsByPasteId.mapValues { ids in
                        var updated = ids
                        updated.remove(tagId)
                        return updated
                    }
                    if let detail = self.activeDetail, detail.tagIds.contains(tagId) {
                        self.openDetail(pasteId: detail.id)
                    }
                }
            } catch let error as CrossPasteError {
                Task { @MainActor [weak self] in
                    guard let self, self.isSubscribed, self.subscriptionEpoch == epoch else { return }
                    self.bannerMessage = AppLifecycleController.describe(error)
                }
            } catch {
                Task { @MainActor [weak self] in
                    guard let self, self.isSubscribed, self.subscriptionEpoch == epoch else { return }
                    self.bannerMessage = error.localizedDescription
                }
            }
        }
    }

    private func applyTags(_ fetched: [PasteTagViewModel]) {
        tags = fetched
        if let activeTag = selectedTagId, !fetched.contains(where: { $0.id == activeTag }) {
            selectedTagId = nil
            submitCurrentQuery()
        }
        if let editingId = editingTagId, !fetched.contains(where: { $0.id == editingId }) {
            editingTagId = nil
        }
    }

    public func linkedTagIds(for pasteId: Int64) -> Set<Int64>? {
        pasteTagIdsByPasteId[pasteId]
    }

    public func pasteTagsState(for pasteId: Int64) -> PasteTagsLoadState {
        if let ids = pasteTagIdsByPasteId[pasteId] {
            return .loaded(ids)
        }
        if failedPasteTagLoads.contains(pasteId) {
            return .failed
        }
        return .loading
    }

    @discardableResult
    public func observePasteTags(
        for pasteId: Int64,
        handler: @escaping @MainActor (PasteTagsLoadState) -> Void
    ) -> UUID {
        let token = UUID()
        pasteTagsObservers[token] = (pasteId, handler)
        return token
    }

    public func removePasteTagsObserver(_ token: UUID) {
        pasteTagsObservers.removeValue(forKey: token)
    }

    private func notifyPasteTagsObservers(for pasteId: Int64) {
        guard !pasteTagsObservers.isEmpty else { return }
        let state = pasteTagsState(for: pasteId)
        let matching = pasteTagsObservers.values.filter { $0.pasteId == pasteId }
        for entry in matching {
            entry.handler(state)
        }
    }

    public func loadPasteTagsIfNeeded(pasteId: Int64, forceRetry: Bool = false) {
        guard isSubscribed, let host else { return }
        if forceRetry {
            failedPasteTagLoads.remove(pasteId)
        } else if failedPasteTagLoads.contains(pasteId) {
            return
        }
        guard pasteTagIdsByPasteId[pasteId] == nil,
              inFlightPasteTagLoads.insert(pasteId).inserted
        else {
            return
        }
        let epoch = subscriptionEpoch
        let startTagVersion = committedTagToggleVersion
        tagQueue.async { [weak self] in
            let result: Result<[Int64], Error> = Result { try host.getPasteTags(pasteId: pasteId) }
            Task { @MainActor [weak self] in
                guard let self else { return }
                if self.subscriptionEpoch == epoch {
                    self.inFlightPasteTagLoads.remove(pasteId)
                }
                guard self.isSubscribed, self.subscriptionEpoch == epoch else { return }
                if let committed = self.latestCommittedPasteTags[pasteId],
                   committed.version > startTagVersion
                {
                    self.failedPasteTagLoads.remove(pasteId)
                    self.pasteTagIdsByPasteId[pasteId] = Set(committed.tagIds)
                } else {
                    switch result {
                    case .success(let fetched):
                        self.failedPasteTagLoads.remove(pasteId)
                        self.pasteTagIdsByPasteId[pasteId] = Set(fetched)
                    case .failure:
                        self.failedPasteTagLoads.insert(pasteId)
                    }
                }
                self.notifyPasteTagsObservers(for: pasteId)
            }
        }
    }

    public func togglePasteTag(pasteId: Int64, tagId: Int64) {
        guard isSubscribed, let host else { return }
        let epoch = subscriptionEpoch
        tagQueue.async { [weak self] in
            do {
                let updatedTagIds = try host.togglePasteTag(pasteId: pasteId, tagId: tagId)
                Task { @MainActor [weak self] in
                    guard let self else { return }
                    // Always record the committed tag set even if the panel closed and reopened
                    // while the write was in flight so reopened previews never stay stale.
                    self.committedTagToggleVersion &+= 1
                    self.latestCommittedPasteTags[pasteId] = (self.committedTagToggleVersion, updatedTagIds)
                    if self.isSubscribed {
                        self.failedPasteTagLoads.remove(pasteId)
                        self.pasteTagIdsByPasteId[pasteId] = Set(updatedTagIds)
                        self.notifyPasteTagsObservers(for: pasteId)
                        if var detail = self.activeDetail, detail.id == pasteId {
                            detail.tagIds = updatedTagIds
                            self.activeDetail = detail
                        }
                    }
                }
            } catch let error as CrossPasteError {
                Task { @MainActor [weak self] in
                    guard let self, self.isSubscribed, self.subscriptionEpoch == epoch else { return }
                    self.bannerMessage = AppLifecycleController.describe(error)
                }
            } catch {
                Task { @MainActor [weak self] in
                    guard let self, self.isSubscribed, self.subscriptionEpoch == epoch else { return }
                    self.bannerMessage = error.localizedDescription
                }
            }
        }
    }

    public func deletePaste(pasteId: Int64) {
        guard let host else { return }
        latestCommittedPasteTags.removeValue(forKey: pasteId)
        pasteTagIdsByPasteId.removeValue(forKey: pasteId)
        failedPasteTagLoads.remove(pasteId)
        inFlightPasteTagLoads.remove(pasteId)
        if activeDetail?.id == pasteId || pendingDetailPasteId == pasteId {
            closeDetail()
        }
        actionQueue.async { [weak self] in
            do {
                try host.deletePaste(pasteId: pasteId)
                Task { @MainActor [weak self] in
                    guard let self else { return }
                    if self.activeDetail?.id == pasteId || self.pendingDetailPasteId == pasteId {
                        self.closeDetail()
                    }
                }
            } catch let error as CrossPasteError {
                Task { @MainActor [weak self] in
                    self?.bannerMessage = AppLifecycleController.describe(error)
                }
            } catch {
                Task { @MainActor [weak self] in
                    self?.bannerMessage = error.localizedDescription
                }
            }
        }
    }

    public func copyPaste(pasteId: Int64, mode: PasteWriteMode = .default) {
        guard let host else { return }
        clipboardWriteQueue.async { [weak self] in
            do {
                _ = try host.copyPaste(pasteId: pasteId, mode: mode, updateCreateTime: false)
                Task { @MainActor [weak self] in
                    self?.bannerMessage = "Copied to clipboard"
                }
            } catch let error as CrossPasteError {
                Task { @MainActor [weak self] in
                    self?.bannerMessage = AppLifecycleController.describe(error)
                }
            } catch {
                Task { @MainActor [weak self] in
                    self?.bannerMessage = error.localizedDescription
                }
            }
        }
    }

    public func updatePasteTitle(
        pasteId: Int64,
        title: String,
        completion: @escaping @MainActor (Bool) -> Void
    ) {
        guard let host else {
            completion(false)
            return
        }
        actionQueue.async { [weak self] in
            do {
                try host.updatePasteTitle(pasteId: pasteId, title: title)
                Task { @MainActor [weak self] in
                    if let idx = self?.items.firstIndex(where: { $0.id == pasteId }) {
                        self?.items[idx].title = title
                    }
                    completion(true)
                }
            } catch let error as CrossPasteError {
                Task { @MainActor [weak self] in
                    self?.bannerMessage = AppLifecycleController.describe(error)
                    completion(false)
                }
            } catch {
                Task { @MainActor [weak self] in
                    self?.bannerMessage = error.localizedDescription
                    completion(false)
                }
            }
        }
    }

    public func cutPaste(pasteId: Int64) {
        guard let host else { return }
        let delayMs = Self.cutUndoDelayMs
        clipboardWriteQueue.async { [weak self] in
            do {
                _ = try host.cutPaste(pasteId: pasteId, undoDelayMs: delayMs)
                Task { @MainActor [weak self] in
                    guard let self else { return }
                    self.pendingCutTimer?.invalidate()
                    self.pendingCutPasteId = pasteId
                    self.bannerMessage = "Cut to clipboard"
                    self.pendingCutTimer = Timer.scheduledTimer(
                        withTimeInterval: Double(delayMs) / 1000.0,
                        repeats: false
                    ) { [weak self] _ in
                        Task { @MainActor [weak self] in
                            if self?.pendingCutPasteId == pasteId {
                                self?.pendingCutPasteId = nil
                                self?.pendingCutTimer = nil
                            }
                        }
                    }
                }
            } catch let error as CrossPasteError {
                Task { @MainActor [weak self] in
                    self?.bannerMessage = AppLifecycleController.describe(error)
                }
            } catch {
                Task { @MainActor [weak self] in
                    self?.bannerMessage = error.localizedDescription
                }
            }
        }
    }

    public func cancelCut() {
        pendingCutTimer?.invalidate()
        pendingCutTimer = nil
        guard let pasteId = pendingCutPasteId, let host else {
            pendingCutPasteId = nil
            return
        }
        pendingCutPasteId = nil
        actionQueue.async { [weak self] in
            do {
                try host.cancelCut(pasteId: pasteId)
                Task { @MainActor [weak self] in
                    self?.bannerMessage = "Cut cancelled"
                }
            } catch let error as CrossPasteError {
                Task { @MainActor [weak self] in
                    self?.bannerMessage = AppLifecycleController.describe(error)
                }
            } catch {
                Task { @MainActor [weak self] in
                    self?.bannerMessage = error.localizedDescription
                }
            }
        }
    }

    public func refreshConnectedDevices() {
        guard isSubscribed, let host else { return }
        let epoch = subscriptionEpoch
        actionQueue.async { [weak self] in
            guard let devices = try? host.listConnectedDevices() else { return }
            Task { @MainActor [weak self] in
                guard let self, self.isSubscribed, self.subscriptionEpoch == epoch else { return }
                if self.connectedDevices != devices {
                    self.connectedDevices = devices
                }
            }
        }
    }

    /// Asynchronous detail fetch used by drag-and-drop providers so full text, rich HTML/RTF,
    /// and multi-file paths load off the main thread without blocking UI interaction.
    public func loadDetailForDragAsync(
        pasteId: Int64,
        completion: @escaping @Sendable (PasteDetailViewModel?) -> Void
    ) {
        guard let host else {
            completion(nil)
            return
        }
        actionQueue.async {
            let detail = try? host.getPasteDetail(pasteId: pasteId)
            completion(detail)
        }
    }

    private func startConnectedDevicesTimer() {
        stopConnectedDevicesTimer()
        let timer = Timer.scheduledTimer(withTimeInterval: 2.0, repeats: true) { [weak self] _ in
            Task { @MainActor [weak self] in
                self?.refreshConnectedDevices()
            }
        }
        connectedDevicesTimer = timer
    }

    private func stopConnectedDevicesTimer() {
        connectedDevicesTimer?.invalidate()
        connectedDevicesTimer = nil
    }

    public func syncPasteToDevice(pasteId: Int64, device: ConnectedDeviceViewModel) {
        guard let host else { return }
        actionQueue.async { [weak self] in
            do {
                try host.syncPasteToDevice(pasteId: pasteId, targetAppInstanceId: device.appInstanceId)
                Task { @MainActor [weak self] in
                    self?.bannerMessage = "Sent to \(device.displayName)"
                }
            } catch let error as CrossPasteError {
                Task { @MainActor [weak self] in
                    self?.bannerMessage = AppLifecycleController.describe(error)
                }
            } catch {
                Task { @MainActor [weak self] in
                    self?.bannerMessage = error.localizedDescription
                }
            }
        }
    }

    private var ocrLanguageConfig: String = ""

    /// Injectable OCR runner for multi-image cards (defaults to macOS Apple Vision `ImageOCRService`).
    public var ocrRecognizer: @Sendable ([String], String, @escaping @MainActor (Result<String, Error>) -> Void) -> Void = {
        paths, legacyConfig, completion in
        ImageOCRService.recognizeText(atPaths: paths, legacyOcrLanguage: legacyConfig, completion: completion)
    }

    public func updateOCRLanguageConfig(_ config: String) {
        ocrLanguageConfig = config
    }

    private func pushFeedback(_ title: String, type: NotificationMessageType) {
        if let onPushNotification {
            onPushNotification(title, type)
        } else {
            bannerMessage = title
        }
    }

    public func extractTextFromImage(path: String) {
        runOcrAndRecord(paths: [path])
    }

    /// Extracts text from every image in `card` in order (matching Kotlin
    /// `ExtractTextMenuContributor.extractText`), joining non-empty results with `\n` and
    /// recording + copying the combined text once.
    public func extractTextFromPaste(_ card: PasteCardViewModel) {
        let fallbackPaths = [card.thumbnailPath ?? card.primaryFilePath]
            .compactMap { $0 }
            .filter { MacOSOCREligibility.isSupportedRasterExtension($0) }
        let needsDetailLookup = (card.fileCount ?? 1) > 1 || fallbackPaths.isEmpty
        if needsDetailLookup, let activeHost = host {
            let pasteId = card.id
            actionQueue.async { [weak self] in
                let detailPaths: [String]
                if let detail = try? activeHost.getPasteDetail(pasteId: pasteId) {
                    let raster = detail.filePaths.filter { MacOSOCREligibility.isSupportedRasterExtension($0) }
                    let existing = raster.filter { MacOSOCREligibility.regularFileExists(atPath: $0) }
                    detailPaths = existing.isEmpty ? raster : existing
                } else {
                    detailPaths = []
                }
                let paths = detailPaths.isEmpty ? fallbackPaths : detailPaths
                Task { @MainActor [weak self] in
                    guard let self, !paths.isEmpty else { return }
                    self.runOcrAndRecord(paths: paths)
                }
            }
            return
        }
        guard !fallbackPaths.isEmpty else { return }
        runOcrAndRecord(paths: fallbackPaths)
    }

    private func runOcrAndRecord(paths: [String]) {
        let activeHost = host
        let languageConfig = ocrLanguageConfig
        ocrRecognizer(paths, languageConfig) { [weak self] result in
            guard let self else { return }
            switch result {
            case let .success(text):
                guard !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
                    return
                }
                if let activeHost {
                    self.actionQueue.async { [weak self] in
                        do {
                            let outcome = try activeHost.recordExtractedText(text: text)
                            Task { @MainActor [weak self] in
                                guard let self, let outcome else { return }
                                if outcome.writtenToClipboard {
                                    self.pushFeedback(self.localeStore.t("copy_successful"), type: .success)
                                } else {
                                    self.pushFeedback(self.localeStore.t("copy_failed"), type: .error)
                                }
                            }
                        } catch {
                            Task { @MainActor [weak self] in
                                guard let self else { return }
                                self.pushFeedback(self.localeStore.t("copy_failed"), type: .error)
                            }
                        }
                    }
                } else {
                    let written = Self.writeLocalOnlyPlainTextToPasteboard(text)
                    self.pushFeedback(
                        self.localeStore.t(written ? "copy_successful" : "copy_failed"),
                        type: written ? .success : .error
                    )
                }
            case let .failure(error):
                self.pushFeedback(error.localizedDescription, type: .error)
            }
        }
    }

    private static func writeLocalOnlyPlainTextToPasteboard(_ text: String) -> Bool {
        let item = NSPasteboardItem()
        item.setString(text, forType: .string)
        item.setData(Data(), forType: NSPasteboard.PasteboardType("com.crosspaste"))
        NSPasteboard.general.clearContents()
        return NSPasteboard.general.writeObjects([item])
    }

    public func openPasteItem(_ card: PasteCardViewModel) {
        let action = PasteFileKindHelper.resolveOpenAction(for: card)
        switch action {
        case let .openURL(url):
            if NSWorkspace.shared.open(url) {
                onRequestHideForExternalOpen?()
            } else {
                pushFeedback(localeStore.t("failed_to_open_link"), type: .error)
            }
        case .invalidURL:
            pushFeedback(localeStore.t("failed_to_open_link"), type: .error)
        case let .openColorPicker(pasteId, initialArgb):
            activeDetail = nil
            activeColorEdit = ColorEditTarget(pasteId: pasteId, initialArgb: initialArgb)
        case let .openRtfTempFile(pasteId):
            openRtfInExternalApp(pasteId: pasteId)
        case let .openFileWithDefaultApp(path):
            let url = URL(fileURLWithPath: path)
            if NSWorkspace.shared.open(url) {
                onRequestHideForExternalOpen?()
            } else {
                pushFeedback(localeStore.t("failed_to_open_file"), type: .error)
            }
        case let .revealInFinder(path):
            let url = URL(fileURLWithPath: path)
            NSWorkspace.shared.activateFileViewerSelecting([url])
            onRequestHideForExternalOpen?()
        case .fileNotFound:
            pushFeedback(localeStore.t("file_not_found"), type: .error)
        case let .openBubbleEditor(pasteId), let .openDetail(pasteId):
            openDetail(pasteId: pasteId)
        }
    }

    private func openRtfInExternalApp(pasteId: Int64) {
        guard let host else {
            openDetail(pasteId: pasteId)
            return
        }
        actionQueue.async { [weak self] in
            do {
                let path = try host.prepareRtfTempFile(pasteId: pasteId)
                Task { @MainActor [weak self] in
                    guard let self else { return }
                    let url = URL(fileURLWithPath: path)
                    if NSWorkspace.shared.open(url) {
                        self.onRequestHideForExternalOpen?()
                    } else {
                        self.pushFeedback(self.localeStore.t("failed_to_open_rtf_pasteboard"), type: .error)
                    }
                }
            } catch {
                Task { @MainActor [weak self] in
                    guard let self else { return }
                    self.pushFeedback(self.localeStore.t("failed_to_open_rtf_pasteboard"), type: .error)
                }
            }
        }
    }

    public func closeColorPicker() {
        activeColorEdit = nil
    }

    public func saveEditedColor(pasteId: Int64, newArgb: Int32, originalArgb: Int32) {
        activeColorEdit = nil
        guard let host else { return }
        actionQueue.async { [weak self] in
            do {
                let outcome = try host.updatePasteColor(
                    pasteId: pasteId,
                    newColorArgb: newArgb,
                    originalColorArgb: originalArgb
                )
                Task { @MainActor [weak self] in
                    guard let self else { return }
                    switch outcome {
                    case .updated:
                        self.pushFeedback(self.localeStore.t("save_successful"), type: .success)
                    case .conflict, .notEditable, .invalidContent:
                        self.pushFeedback(self.localeStore.t("save_failed"), type: .error)
                    }
                }
            } catch {
                Task { @MainActor [weak self] in
                    guard let self else { return }
                    self.pushFeedback(self.localeStore.t("save_failed"), type: .error)
                }
            }
        }
    }

    public func openDetail(pasteId: Int64) {
        guard isSubscribed, let host else { return }
        detailRequestToken &+= 1
        let token = detailRequestToken
        let epoch = subscriptionEpoch
        let startTagVersion = committedTagToggleVersion
        pendingDetailPasteId = pasteId
        isLoadingDetail = true
        actionQueue.async { [weak self] in
            do {
                var detail = try host.getPasteDetail(pasteId: pasteId)
                Task { @MainActor [weak self] in
                    guard let self,
                          self.isSubscribed,
                          self.subscriptionEpoch == epoch,
                          self.detailRequestToken == token
                    else {
                        return
                    }
                    if let committed = self.latestCommittedPasteTags[pasteId],
                       committed.version > startTagVersion
                    {
                        detail.tagIds = committed.tagIds
                    }
                    self.pendingDetailPasteId = nil
                    self.isLoadingDetail = false
                    self.failedPasteTagLoads.remove(pasteId)
                    self.pasteTagIdsByPasteId[pasteId] = Set(detail.tagIds)
                    self.activeDetail = detail
                }
            } catch let error as CrossPasteError {
                Task { @MainActor [weak self] in
                    guard let self,
                          self.isSubscribed,
                          self.subscriptionEpoch == epoch,
                          self.detailRequestToken == token
                    else {
                        return
                    }
                    self.pendingDetailPasteId = nil
                    self.isLoadingDetail = false
                    self.bannerMessage = AppLifecycleController.describe(error)
                }
            } catch {
                Task { @MainActor [weak self] in
                    guard let self,
                          self.isSubscribed,
                          self.subscriptionEpoch == epoch,
                          self.detailRequestToken == token
                    else {
                        return
                    }
                    self.pendingDetailPasteId = nil
                    self.isLoadingDetail = false
                    self.bannerMessage = error.localizedDescription
                }
            }
        }
    }

    public func closeDetail() {
        detailRequestToken &+= 1
        pendingDetailPasteId = nil
        isLoadingDetail = false
        activeDetail = nil
    }

    /// Refreshes relative time labels for all currently loaded items without republishing history.
    public func refreshRelativeTimes() {
        guard !items.isEmpty else {
            relativeTimeLabels = [:]
            return
        }
        let timestamps = items.map(\.createdAtMs)
        let labels: [RelativeTime]
        if let host {
            labels = host.formatRelativeTimes(timestampsMs: timestamps)
        } else {
            let now = Date()
            labels = timestamps.map { ts in
                RelativeTime(
                    value: nil,
                    unit: .now,
                    label: ColorFormatting.formatTimestamp(ms: ts, now: now)
                )
            }
        }
        var map: [Int64: String] = [:]
        map.reserveCapacity(items.count)
        for (item, rt) in zip(items, labels) {
            map[item.id] = rt.label
        }
        if relativeTimeLabels != map {
            relativeTimeLabels = map
        }
    }

    public func relativeTimeLabel(for pasteId: Int64) -> String {
        relativeTimeLabels[pasteId] ?? ""
    }

    private func startRelativeTimeTimer() {
        stopRelativeTimeTimer()
        let timer = Timer.scheduledTimer(withTimeInterval: 15.0, repeats: true) { [weak self] _ in
            Task { @MainActor [weak self] in
                self?.refreshRelativeTimes()
            }
        }
        relativeTimeTimer = timer
    }

    private func stopRelativeTimeTimer() {
        relativeTimeTimer?.invalidate()
        relativeTimeTimer = nil
    }

    public func submitCurrentQuery() {
        currentGeneration &+= 1
        lastAppliedRevision = 0
        extraPagesItems = []
        nextCursor = nil
        isLoadingMore = false
        isRefreshingTail = false
        pendingLoadMore = false
        tailRefreshRetryRequest = nil
        tailRefreshExecutor.cancelAll()
        applySelectedIds([])

        guard isSubscribed, let handle = subscriptionHandle else { return }
        let query = makeQuery(generation: currentGeneration, after: nil)
        controlQueue.async {
            handle.setQuery(query: query)
        }
    }

    /// Applies a live snapshot from the Rust subscription, discarding stale generations and older
    /// revisions, preserving selection by stable `id`, and keeping any loaded extra pages
    /// contiguous with the refreshed first page.
    public func applySnapshot(_ snapshot: HistorySnapshot) {
        guard snapshot.queryGeneration == currentGeneration else {
            return
        }
        if snapshot.revision < lastAppliedRevision {
            return
        }
        let generationChanged = snapshot.queryGeneration != displayedGeneration
        let previousItems = items
        let previousPrimaryIndex: Int? = generationChanged ? nil : selectedIndex
        lastAppliedRevision = snapshot.revision
        displayedGeneration = snapshot.queryGeneration
        tailRefreshRetryRequest = nil

        if isLoadingMore {
            // An in-flight load-more was issued against an older revision/cursor. Mark it pending
            // so it will retry against the reconciled cursor once this refresh settles.
            pendingLoadMore = true
            isLoadingMore = false
        }

        if extraPagesItems.isEmpty || !snapshot.hasMore || snapshot.items.isEmpty {
            tailRefreshExecutor.cancelAll()
            isRefreshingTail = false
            extraPagesItems = []
            items = snapshot.items
            nextCursor = snapshot.nextCursor
            hasMore = snapshot.hasMore
            if !generationChanged && Self.isInPlaceRemoval(previousItems: previousItems, nextItems: items) {
                itemRemovalRevision &+= 1
            }
            reconcileSelection(previousPrimaryIndex: previousPrimaryIndex)
            if generationChanged && !items.isEmpty {
                scrollToTopToken &+= 1
            }
            if pendingLoadMore {
                pendingLoadMore = false
                if hasMore {
                    loadMoreIfNeeded()
                }
            }
            return
        } else if let boundary = snapshot.items.last {
            // Preserve all previously loaded rows strictly older than the refreshed first page's
            // tail in `(createdAtMs, id)` keyset order so items pushed off page 1 (e.g. when a new
            // capture arrives) never leave a gap or break selection.
            var seenIds = Set(snapshot.items.map(\.id))
            let contiguousTail = items.filter { candidate in
                Self.isStrictlyOlder(candidate, than: boundary)
                    && seenIds.insert(candidate.id).inserted
            }
            extraPagesItems = contiguousTail
            items = snapshot.items + contiguousTail
            if !generationChanged && Self.isInPlaceRemoval(previousItems: previousItems, nextItems: items) {
                itemRemovalRevision &+= 1
            }
            if contiguousTail.isEmpty {
                tailRefreshExecutor.cancelAll()
                isRefreshingTail = false
                nextCursor = snapshot.nextCursor
                hasMore = snapshot.hasMore
                reconcileSelection(previousPrimaryIndex: previousPrimaryIndex)
                if generationChanged && !items.isEmpty {
                    scrollToTopToken &+= 1
                }
                if pendingLoadMore {
                    pendingLoadMore = false
                    if hasMore {
                        loadMoreIfNeeded()
                    }
                }
                return
            } else if let firstPageCursor = snapshot.nextCursor, let host {
                let request = TailRefreshRequest(
                    firstPageItems: snapshot.items,
                    initialCursor: firstPageCursor,
                    targetExtraCount: contiguousTail.count,
                    generation: currentGeneration,
                    revision: snapshot.revision,
                    searchText: searchText,
                    kindFilter: selectedKind.map { [$0] } ?? [],
                    tagId: selectedTagId,
                    subscriptionEpoch: subscriptionEpoch
                )
                startTailRefresh(request: request, host: host)
            } else {
                tailRefreshExecutor.cancelAll()
                isRefreshingTail = false
            }
        }

        reconcileSelection(previousPrimaryIndex: previousPrimaryIndex)
        if generationChanged && !items.isEmpty {
            scrollToTopToken &+= 1
        }
    }

    /// Requests the next page using `nextCursor` when scrolling to the bottom of the list.
    public func loadMoreIfNeeded() {
        guard isSubscribed, isSnapshotCurrent, !isLoadingMore, let host else {
            return
        }
        if isRefreshingTail {
            // Defer until the in-flight tail refresh reconciles `nextCursor` and `hasMore`.
            pendingLoadMore = true
            return
        }
        if let retryRequest = tailRefreshRetryRequest {
            // A previous tail refresh failed, so `nextCursor` is still from before the refresh.
            // Reconcile the tail first, then automatically append the next page once reconciled.
            tailRefreshRetryRequest = nil
            pendingLoadMore = true
            startTailRefresh(request: retryRequest, host: host)
            return
        }
        guard hasMore, let cursor = nextCursor else {
            return
        }

        isLoadingMore = true
        let generation = currentGeneration
        let revision = lastAppliedRevision
        let epoch = subscriptionEpoch
        let query = makeQuery(generation: generation, after: cursor)

        loadMoreQueue.async { [weak self] in
            do {
                let page = try host.queryHistoryPage(query: query)
                Task { @MainActor [weak self] in
                    guard let self, self.isSubscribed, self.subscriptionEpoch == epoch else { return }
                    self.applyNextPage(
                        page,
                        expectedGeneration: generation,
                        expectedRevision: revision,
                        expectedCursor: cursor
                    )
                }
            } catch let error as CrossPasteError {
                Task { @MainActor [weak self] in
                    guard let self,
                          self.isSubscribed,
                          self.subscriptionEpoch == epoch,
                          self.currentGeneration == generation,
                          self.lastAppliedRevision == revision
                    else {
                        return
                    }
                    self.isLoadingMore = false
                    self.bannerMessage = AppLifecycleController.describe(error)
                }
            } catch {
                Task { @MainActor [weak self] in
                    guard let self,
                          self.isSubscribed,
                          self.subscriptionEpoch == epoch,
                          self.currentGeneration == generation,
                          self.lastAppliedRevision == revision
                    else {
                        return
                    }
                    self.isLoadingMore = false
                    self.bannerMessage = error.localizedDescription
                }
            }
        }
    }

    public func applyNextPage(
        _ page: HistorySnapshot,
        expectedGeneration: UInt64,
        expectedRevision: UInt64? = nil,
        expectedCursor: HistoryCursor? = nil
    ) {
        let revisionMatches = expectedRevision.map { $0 == lastAppliedRevision } ?? true
        let cursorMatches = expectedCursor.map { $0 == nextCursor } ?? true

        guard expectedGeneration == currentGeneration,
              page.queryGeneration == currentGeneration,
              revisionMatches,
              cursorMatches,
              !isRefreshingTail,
              tailRefreshRetryRequest == nil
        else {
            // Discard stale page from an older generation, revision, or unreconciled cursor.
            if expectedGeneration == currentGeneration && isRefreshingTail {
                pendingLoadMore = true
            }
            return
        }

        isLoadingMore = false
        var seenIds = Set(items.map(\.id))
        let newItems = page.items.filter { seenIds.insert($0.id).inserted }
        if !newItems.isEmpty {
            extraPagesItems.append(contentsOf: newItems)
            items.append(contentsOf: newItems)
        }
        nextCursor = page.nextCursor
        hasMore = page.hasMore && page.nextCursor != nil
        reconcileSelection()
    }

    /// Selects a card matching Kotlin `PasteSelectionViewModel.clickSelectedIndex`:
    /// - Without `Shift`: replaces selection with `[pasteId]`.
    /// - With `Shift`: toggles `pasteId` in ordered selection, preserving click order and never
    ///   removing the last remaining selected card.
    public func select(pasteId: Int64, isShiftPressed: Bool = false) {
        guard items.contains(where: { $0.id == pasteId }) else { return }
        if !isShiftPressed {
            applySelectedIds([pasteId])
            requestScrollToSelection(pasteId)
            return
        }

        let current = effectiveSelectedIds()
        if current.contains(pasteId) {
            if current.count > 1 {
                applySelectedIds(current.filter { $0 != pasteId })
            } else {
                applySelectedIds(current)
            }
        } else {
            applySelectedIds(current + [pasteId])
            requestScrollToSelection(pasteId)
        }
    }

    /// Resets multi-selection back to the first item after pasting (matching Kotlin
    /// `PasteSelectionViewModel.toPaste()`).
    public func clearSelectionAfterPaste() {
        applySelectedIds(items.first.map { [$0.id] } ?? [])
    }

    /// Moves selection by `delta` matching Kotlin `selectPrev` / `selectNext`:
    /// when multiple items are selected, stepping backward starts from `minIndex - 1` and stepping
    /// forward starts from `maxIndex + 1`, collapsing to a single selection.
    public func moveSelection(delta: Int) {
        guard !items.isEmpty else {
            applySelectedIds([])
            return
        }
        let indices = selectedIndices
        let next: Int
        if delta < 0 {
            next = max((indices.min() ?? 0) + delta, 0)
        } else if delta > 0 {
            next = min((indices.max() ?? 0) + delta, items.count - 1)
        } else {
            next = indices.first ?? 0
        }
        applySelectedIds([items[next].id])
        requestScrollToSelection(items[next].id)
    }

    private func startTailRefresh(request: TailRefreshRequest, host: AppHostProtocol) {
        isRefreshingTail = true
        tailRefreshExecutor.enqueue(
            request: request,
            host: host,
            pageLimit: pageSize
        ) { [weak self] req, token, succeeded, collected, cursor, more in
            guard let self,
                  !token.isCancelled,
                  self.isSubscribed,
                  self.subscriptionEpoch == req.subscriptionEpoch,
                  self.currentGeneration == req.generation,
                  self.lastAppliedRevision == req.revision
            else {
                return
            }

            self.isRefreshingTail = false
            if succeeded {
                self.tailRefreshRetryRequest = nil
                let previousItems = self.items
                let previousPrimaryIndex = self.selectedIndex
                var seenIds = Set(req.firstPageItems.map(\.id))
                let dedupedTail = collected.filter { seenIds.insert($0.id).inserted }
                self.extraPagesItems = dedupedTail
                self.items = req.firstPageItems + dedupedTail
                self.nextCursor = cursor
                self.hasMore = more
                if Self.isInPlaceRemoval(previousItems: previousItems, nextItems: self.items) {
                    self.itemRemovalRevision &+= 1
                }
                self.reconcileSelection(previousPrimaryIndex: previousPrimaryIndex)

                if self.pendingLoadMore {
                    self.pendingLoadMore = false
                    if self.hasMore {
                        self.loadMoreIfNeeded()
                    }
                }
            } else {
                // Keep the unreconciled refresh request so the next load-more reconciles the tail
                // first instead of appending from the stale pre-refresh cursor.
                self.tailRefreshRetryRequest = req
                self.pendingLoadMore = false
            }
        }
    }

    /// Returns `true` when `nextItems` removes at least one item from `previousItems` without
    /// prepending a brand-new item at index 0 (e.g., deleting a clipboard item in place).
    static func isInPlaceRemoval(
        previousItems: [PasteCardViewModel],
        nextItems: [PasteCardViewModel]
    ) -> Bool {
        guard !previousItems.isEmpty, !nextItems.isEmpty else { return false }
        let previousIds = Set(previousItems.map(\.id))
        let nextIds = Set(nextItems.map(\.id))
        guard previousIds.contains(where: { !nextIds.contains($0) }) else {
            return false
        }
        if let nextFirst = nextItems.first, !previousIds.contains(nextFirst.id) {
            return false
        }
        return true
    }

    private func requestScrollToSelection(_ pasteId: Int64) {
        nextSelectionScrollToken &+= 1
        scrollToSelectionRequest = SelectionScrollRequest(
            token: nextSelectionScrollToken,
            pasteId: pasteId
        )
    }

    private static func isStrictlyOlder(_ lhs: PasteCardViewModel, than rhs: PasteCardViewModel) -> Bool {
        if lhs.createdAtMs != rhs.createdAtMs {
            return lhs.createdAtMs < rhs.createdAtMs
        }
        return lhs.id < rhs.id
    }

    private func effectiveSelectedIds() -> [Int64] {
        guard !items.isEmpty else { return [] }
        let validIds = Set(items.map(\.id))
        let existing = selectedPasteIds.filter { validIds.contains($0) }
        if !existing.isEmpty {
            return existing
        }
        return [items[0].id]
    }

    private func applySelectedIds(_ ids: [Int64]) {
        var seen = Set<Int64>()
        let deduped = ids.filter { seen.insert($0).inserted }
        if selectedPasteIds != deduped {
            selectedPasteIds = deduped
        }
        let primary = deduped.first
        if selectedPasteId != primary {
            selectedPasteId = primary
        }
    }

    private func reconcileSelection(previousPrimaryIndex: Int? = nil) {
        refreshRelativeTimes()
        guard !items.isEmpty else {
            applySelectedIds([])
            return
        }
        let validIds = Set(items.map(\.id))
        let preserved = selectedPasteIds.filter { validIds.contains($0) }
        if !preserved.isEmpty {
            applySelectedIds(preserved)
        } else if let previousPrimaryIndex {
            let fallbackIndex = min(max(previousPrimaryIndex, 0), items.count - 1)
            applySelectedIds([items[fallbackIndex].id])
        } else {
            applySelectedIds([items[0].id])
        }
    }

    private func makeQuery(generation: UInt64, after: HistoryCursor?) -> HistoryQuery {
        HistoryQuery(
            generation: generation,
            searchText: searchText,
            kindFilter: selectedKind.map { [$0] } ?? [],
            localOnly: nil,
            tagId: selectedTagId,
            limit: pageSize,
            after: after
        )
    }
}
