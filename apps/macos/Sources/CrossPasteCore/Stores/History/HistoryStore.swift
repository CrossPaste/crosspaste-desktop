import CrossPasteFFI
import Foundation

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
///
/// Split across cohesive domain extensions under `Stores/History/`:
/// - `HistoryStore.swift`: observable state, subscription lifecycle, search/filter/focus, relative times
/// - `HistoryStore+Pagination.swift`: snapshot merge, cursor pagination, tail refresh, selection
/// - `HistoryStore+Tags.swift`: tag bar CRUD, inline tag editing, lazy per-paste tag cache
/// - `HistoryStore+Actions.swift`: clipboard copy/cut/delete, connected devices, OCR, external open, detail
@MainActor
public final class HistoryStore: ObservableObject {
    public nonisolated static let defaultPageSize: UInt32 = 50
    public nonisolated static let cutUndoDelayMs: Int64 = 60_000

    @Published public var searchText: String = ""
    @Published public internal(set) var selectedKind: PasteKind?
    @Published public internal(set) var selectedTagId: Int64?
    @Published public internal(set) var tags: [PasteTagViewModel] = []
    /// Cached per-paste tag memberships read lazily by card context menus (intentionally NOT
    /// `@Published` so loading tag memberships never invalidates `HistoryPanelView` during scrolling).
    public internal(set) var pasteTagIdsByPasteId: [Int64: Set<Int64>] = [:]
    public internal(set) var failedPasteTagLoads: Set<Int64> = []
    @Published public internal(set) var relativeTimeLabels: [Int64: String] = [:]
    @Published public internal(set) var syncProgressByPasteId: [Int64: Float] = [:]
    @Published public internal(set) var downloadingOriginalPasteIds: Set<Int64> = []
    @Published public var activeDetail: PasteDetailViewModel?
    @Published public var activeColorEdit: ColorEditTarget?
    @Published public internal(set) var isLoadingDetail: Bool = false
    @Published public var showTop9Badges: Bool = false
    @Published public internal(set) var searchWindowHeight: CGFloat = SearchWindowMetrics.defaultHeight
    @Published public internal(set) var uiFontFamily: String?
    @Published public internal(set) var themeMode: ThemeMode = .system

    @Published public internal(set) var items: [PasteCardViewModel] = []
    @Published public internal(set) var selectedPasteId: Int64?
    /// Ordered multi-selection of paste IDs matching Kotlin `PasteSelectionViewModel._selectedIds`.
    /// Empty means no selection (or falls back to the first row when `items` is non-empty).
    @Published public internal(set) var selectedPasteIds: [Int64] = []
    @Published public internal(set) var hasMore: Bool = false
    @Published public internal(set) var isLoadingMore: Bool = false
    @Published public internal(set) var isSubscribed: Bool = false
    @Published public internal(set) var syncStatus: SyncStatus?
    @Published public var bannerMessage: String?
    @Published public internal(set) var displayedGeneration: UInt64 = 0

    // 5-zone focus navigation, pending cut undo, connected devices, and scroll-to-start trigger.
    @Published public var focusedZone: SearchFocusZone = .pasteList
    @Published public var isTypeMenuOpen: Bool = false
    @Published public var highlightedTypeIndex: Int = 0
    @Published public var highlightedTagIndex: Int = 0
    @Published public var isSearchCaretAtEnd: Bool = true
    @Published public internal(set) var pendingCutPasteId: Int64?
    @Published public internal(set) var connectedDevices: [ConnectedDeviceViewModel] = []
    @Published public internal(set) var scrollToTopToken: Int = 0
    @Published public internal(set) var scrollToTopAnimated: Bool = false
    @Published public internal(set) var scrollToSelectionRequest: SelectionScrollRequest?
    @Published public internal(set) var itemRemovalRevision: Int = 0
    @Published public var editingCardTitlePasteId: Int64?
    @Published public var draftNewTag: DraftNewTag?
    @Published public var editingTagId: Int64?

    /// Invoked when an `Open`/`Edit` card action hands off to an external OS application (browser,
    /// Finder, Preview, TextEdit) so the floating search window hides cleanly.
    public var onRequestHideForExternalOpen: (() -> Void)?
    /// Optional toast sink (wired to `NotificationStore` by `FloatingPanelController`).
    public var onPushNotification: ((String, NotificationMessageType) -> Void)?
    /// Injectable OCR runner for multi-image cards (defaults to macOS Apple Vision `ImageOCRService`).
    public var ocrRecognizer: @Sendable ([String], String, @escaping @MainActor (Result<String, Error>) -> Void) -> Void = {
        paths, legacyConfig, completion in
        ImageOCRService.recognizeText(atPaths: paths, legacyOcrLanguage: legacyConfig, completion: completion)
    }

    public var isEditingTag: Bool {
        draftNewTag != nil || editingTagId != nil
    }

    public internal(set) var currentGeneration: UInt64 = 0
    public internal(set) var lastAppliedRevision: UInt64 = 0

    /// True only once the displayed snapshot matches the latest submitted query generation.
    /// Paste actions are gated on this so stale rows from a previous query cannot be pasted.
    public var isSnapshotCurrent: Bool {
        currentGeneration > 0 && displayedGeneration == currentGeneration
    }

    public let localeStore: LocaleStore

    let pageSize: UInt32
    let windowReducer: HistoryWindowReducer
    /// Dedicated fast control queue for `subscribeHistory` and `setQuery` so search/reopen never
    /// blocks behind multi-page tail refreshes, detail reads, or tag/paste mutations.
    let controlQueue = DispatchQueue(label: "com.crosspaste.macos.history-control", qos: .userInitiated)
    /// Dedicated queue for user-initiated `loadMoreIfNeeded` page reads.
    let loadMoreQueue = DispatchQueue(label: "com.crosspaste.macos.history-load-more", qos: .userInitiated)
    /// Concurrent queue for on-demand detail reads and paste actions so slow reads never
    /// stall search or re-subscription.
    let actionQueue = DispatchQueue(
        label: "com.crosspaste.macos.history-actions",
        qos: .userInitiated,
        attributes: .concurrent
    )
    /// Serial queue shared with `PasteActionController` for clipboard writes (`copyPaste`,
    /// `cutPaste`) so a user copy/cut cannot race ahead of an already-started FFI write from a
    /// cancelled sequential paste batch and get overwritten afterward.
    let clipboardWriteQueue: DispatchQueue
    /// Serial queue for tag list reads and mutations so tag snapshots always publish in order.
    let tagQueue = DispatchQueue(label: "com.crosspaste.macos.history-tags", qos: .userInitiated)
    let tailRefreshExecutor = TailRefreshExecutor()

    var host: AppHostProtocol?
    let historySubscription = ManagedSubscription<any SubscriptionHandleProtocol> { $0.cancel() }
    let syncProgressSubscription = ManagedSubscription<any SyncProgressSubscriptionHandleProtocol> { $0.cancel() }
    var lastAppliedSyncProgressRevision: UInt64 = 0
    var subscriptionEpoch: UInt64 = 0
    var tailRefreshRetryContext: TailRefreshRequest?
    var relativeTimeTimer: Timer?
    var connectedDevicesTimer: Timer?
    var pendingCutTimer: Timer?
    var detailRequestToken: UInt64 = 0
    var pendingDetailPasteId: Int64?
    var tagListVersion: UInt64 = 0
    var lastAppliedTagVersion: UInt64 = 0
    var committedTagToggleVersion: UInt64 = 0
    var latestCommittedPasteTags: [Int64: (version: UInt64, tagIds: [Int64])] = [:]
    var inFlightPasteTagLoads: Set<Int64> = []
    var pasteTagsObservers: [UUID: (pasteId: Int64, handler: @MainActor (PasteTagsLoadState) -> Void)] = [:]
    var nextSelectionScrollToken: Int = 0
    var ocrLanguageConfig: String = ""

    public init(
        pageSize: UInt32 = HistoryStore.defaultPageSize,
        localeStore: LocaleStore? = nil,
        clipboardWriteQueue: DispatchQueue = ClipboardWriteQueue.shared
    ) {
        self.localeStore = localeStore ?? LocaleStore()
        self.pageSize = pageSize
        self.windowReducer = HistoryWindowReducer(pageSize: pageSize)
        self.clipboardWriteQueue = clipboardWriteQueue
    }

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

    // MARK: - Subscription Lifecycle

    public func activateSubscription(host: AppHostProtocol) {
        deactivateSubscription()

        self.host = host
        self.searchWindowHeight = CGFloat(host.searchWindowHeight())
        isSubscribed = true
        showTop9Badges = false
        bannerMessage = nil
        tailRefreshRetryContext = nil
        lastAppliedTagVersion = 0
        lastAppliedSyncProgressRevision = 0
        syncProgressByPasteId = [:]
        downloadingOriginalPasteIds = []
        startRelativeTimeTimer()
        startConnectedDevicesTimer()
        refreshTags()
        refreshConnectedDevices()

        let subState = windowReducer.beginSubscription()
        syncReducerState(subState)
        let generation = currentGeneration
        let epoch = subscriptionEpoch
        let initialQuery = makeQuery(generation: generation, after: nil)

        let bridge = HistoryListenerBridge { [weak self] snapshot in
            self?.applySnapshot(snapshot)
        }
        historySubscription.beginAsync(bridge: bridge)

        let progressBridge = SyncProgressListenerBridge { [weak self] snapshot in
            self?.applySyncProgressSnapshot(snapshot)
        }
        syncProgressSubscription.beginAsync(bridge: progressBridge)

        controlQueue.async { [weak self] in
            if let progressHandle = try? host.subscribeSyncProgress(listener: progressBridge) {
                Task { @MainActor [weak self] in
                    guard let self, self.isSubscribed, self.subscriptionEpoch == epoch else {
                        progressHandle.cancel()
                        return
                    }
                    self.syncProgressSubscription.commitAsync(progressHandle, for: progressBridge)
                }
            }

            do {
                let handle = try host.subscribeHistory(initialQuery: initialQuery, listener: bridge)
                Task { @MainActor [weak self] in
                    guard let self, self.isSubscribed, self.subscriptionEpoch == epoch else {
                        handle.cancel()
                        return
                    }
                    guard self.historySubscription.commitAsync(handle, for: bridge) else {
                        return
                    }
                    // If the user already typed a newer query while subscribe was starting, push it.
                    if self.currentGeneration != generation {
                        let latestQuery = self.makeQuery(generation: self.currentGeneration, after: nil)
                        self.controlQueue.async {
                            handle.setQuery(query: latestQuery)
                        }
                    }
                }
            } catch {
                bridge.invalidate()
                Task { @MainActor [weak self] in
                    guard let self, self.isSubscribed, self.subscriptionEpoch == epoch else { return }
                    self.bannerMessage = CrossPasteErrorFormatter.describe(error)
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
        downloadingOriginalPasteIds = []
        closeColorPicker()
        closeDetail()
        tailRefreshRetryContext = nil
        syncReducerState(windowReducer.deactivate())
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
        historySubscription.detach()
        syncProgressSubscription.detach()
    }

    /// Releases rendered clipboard card view models and per-card caches after the search panel has
    /// stayed hidden past its idle grace period. No-op if a subscription is currently active.
    public func releaseIdleItems() {
        guard !isSubscribed else { return }
        if !items.isEmpty {
            items = []
        }
        if !relativeTimeLabels.isEmpty {
            relativeTimeLabels = [:]
        }
        latestCommittedPasteTags.removeAll()
        if !selectedPasteIds.isEmpty {
            selectedPasteIds = []
        }
        if selectedPasteId != nil {
            selectedPasteId = nil
        }
        if hasMore {
            hasMore = false
        }
    }

    public func applySyncProgressSnapshot(_ snapshot: SyncProgressSnapshot) {
        guard isSubscribed else { return }
        guard snapshot.revision > lastAppliedSyncProgressRevision else { return }
        lastAppliedSyncProgressRevision = snapshot.revision
        let pendingDetailId = activeDetail?.cloudOriginalPending == true ? activeDetail?.id : nil
        let detailHadActiveProgress = pendingDetailId.map { syncProgressByPasteId[$0] != nil } ?? false
        var next: [Int64: Float] = [:]
        next.reserveCapacity(snapshot.items.count)
        for item in snapshot.items {
            next[item.pasteId] = PasteProgressBarMetrics.clampedFraction(item.progress)
        }
        if syncProgressByPasteId != next {
            syncProgressByPasteId = next
        }
        if let detailId = pendingDetailId,
           detailHadActiveProgress,
           next[detailId] == nil,
           !downloadingOriginalPasteIds.contains(detailId),
           pendingDetailPasteId != detailId
        {
            openDetail(pasteId: detailId)
        }
    }

    // MARK: - Search, Filters & 5-Zone Focus Navigation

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
        scrollToTopAnimated = false
        scrollToTopToken &+= 1
        if hadFilters || !isSubscribed {
            // Clear selection so the first snapshot of the unfiltered query selects index 0
            // instead of preserving an item ID left over from the previous filtered snapshot.
            syncReducerState(windowReducer.setSelectedIds(ids: []).state)
            if hadFilters && isSubscribed {
                submitCurrentQuery()
            }
        } else {
            syncReducerState(windowReducer.resetSelectionToFirst().state)
        }
    }

    public func scrollToStart() {
        if !items.isEmpty {
            syncReducerState(windowReducer.resetSelectionToFirst().state)
        }
        scrollToTopAnimated = true
        scrollToTopToken &+= 1
    }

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

    public func submitCurrentQuery() {
        tailRefreshRetryContext = nil
        tailRefreshExecutor.cancelAll()
        syncReducerState(windowReducer.beginNewQuery())

        guard isSubscribed, let handle = historySubscription.handle else { return }
        let query = makeQuery(generation: currentGeneration, after: nil)
        controlQueue.async {
            handle.setQuery(query: query)
        }
    }

    // MARK: - Relative Time Formatting

    /// Refreshes relative time labels for all currently loaded items without republishing history.
    public func refreshRelativeTimes() {
        guard !items.isEmpty else {
            relativeTimeLabels = [:]
            return
        }
        let map = formattedRelativeTimeMap(for: items)
        if relativeTimeLabels != map {
            relativeTimeLabels = map
        }
    }

    /// Incrementally formats relative time labels for newly appended pagination items so scrolling
    /// through large histories never re-formats all previously loaded items on every page load.
    func appendRelativeTimes(for newItems: [PasteCardViewModel]) {
        guard !newItems.isEmpty else { return }
        let additions = formattedRelativeTimeMap(for: newItems)
        var updated = relativeTimeLabels
        updated.reserveCapacity(updated.count + additions.count)
        for (id, label) in additions {
            updated[id] = label
        }
        if relativeTimeLabels != updated {
            relativeTimeLabels = updated
        }
    }

    private func formattedRelativeTimeMap(for targetItems: [PasteCardViewModel]) -> [Int64: String] {
        let timestamps = targetItems.map(\.createdAtMs)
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
        map.reserveCapacity(targetItems.count)
        for (item, rt) in zip(targetItems, labels) {
            map[item.id] = rt.label
        }
        return map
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

    // MARK: - Shared Store Helpers

    func pushFeedback(_ title: String, type: NotificationMessageType) {
        if let onPushNotification {
            onPushNotification(title, type)
        } else {
            bannerMessage = title
        }
    }

    func syncReducerState(_ state: HistoryWindowStateSnapshot) {
        currentGeneration = state.currentGeneration
        displayedGeneration = state.displayedGeneration
        lastAppliedRevision = state.lastAppliedRevision
        if hasMore != state.hasMore {
            hasMore = state.hasMore
        }
        if isLoadingMore != state.isLoadingMore {
            isLoadingMore = state.isLoadingMore
        }
        if selectedPasteIds != state.selectedIds {
            selectedPasteIds = state.selectedIds
        }
        if selectedPasteId != state.selectedId {
            selectedPasteId = state.selectedId
        }
    }

    func makeQuery(generation: UInt64, after: HistoryCursor?) -> HistoryQuery {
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
