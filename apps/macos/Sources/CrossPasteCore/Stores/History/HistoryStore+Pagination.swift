import CrossPasteFFI
import Foundation

struct TailRefreshRequest: Sendable {
    let firstPageItems: [PasteCardViewModel]
    let spec: HistoryTailRefreshSpec
    let searchText: String
    let kindFilter: [PasteKind]
    let tagId: Int64?
    let subscriptionEpoch: UInt64
}

/// Coalesces rapid tail-refresh requests on a dedicated background queue so at most one pending
/// refresh is retained, and cancels superseded work between individual page reads.
final class TailRefreshExecutor: @unchecked Sendable {
    typealias Completion = @MainActor (
        TailRefreshRequest,
        CancellationToken,
        Bool,
        [PasteCardViewModel],
        HistoryCursor?,
        Bool
    ) -> Void

    private struct WorkItem {
        let request: TailRefreshRequest
        let host: AppHostProtocol
        let pageLimit: UInt32
        let token: CancellationToken
        let completion: Completion
    }

    private let queue = DispatchQueue(label: "com.crosspaste.macos.history-tail-refresh", qos: .userInitiated)
    private let lock = NSLock()
    private var activeToken: CancellationToken?
    private var pendingWork: WorkItem?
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
        completion: @escaping Completion
    ) {
        let token = CancellationToken()
        let shouldStart: Bool = {
            lock.lock()
            defer { lock.unlock() }
            // Cancel any running or pending obsolete refresh immediately.
            activeToken?.cancel()
            pendingWork?.token.cancel()
            pendingWork = WorkItem(
                request: request,
                host: host,
                pageLimit: pageLimit,
                token: token,
                completion: completion
            )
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
            let next: WorkItem? = {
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
            var cursor: HistoryCursor? = work.request.spec.initialCursor
            var more = true
            var succeeded = true
            let targetExtraCount = Int(work.request.spec.targetExtraCount)

            while collected.count < targetExtraCount, let currentCursor = cursor {
                if work.token.isCancelled {
                    break
                }
                let remaining = targetExtraCount - collected.count
                let limit = min(work.pageLimit, UInt32(remaining))
                let query = HistoryQuery(
                    generation: work.request.spec.generation,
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

extension HistoryStore {
    /// Applies a live snapshot from the Rust subscription, discarding stale generations and older
    /// revisions, preserving selection by stable `id`, and keeping any loaded extra pages
    /// contiguous with the refreshed first page via `crosspaste-ui-core::HistoryWindowReducer`.
    public func applySnapshot(_ snapshot: HistorySnapshot) {
        let headKeys = snapshot.items.map { HistoryItemKey(id: $0.id, createdAtMs: $0.createdAtMs) }
        let effect = windowReducer.applySnapshot(
            queryGeneration: snapshot.queryGeneration,
            revision: snapshot.revision,
            headItems: headKeys,
            nextCursor: snapshot.nextCursor,
            hasMore: snapshot.hasMore,
            hasHost: host != nil,
            resetSelectionOnGenerationChange: false
        )
        guard effect.applied else { return }

        tailRefreshRetryContext = nil
        if effect.cancelTailRefresh {
            tailRefreshExecutor.cancelAll()
        }

        if effect.survivingExistingTailIndices.isEmpty {
            items = snapshot.items
        } else {
            let survivingTail = effect.survivingExistingTailIndices.map { items[Int($0)] }
            items = snapshot.items + survivingTail
        }

        syncReducerState(effect.state)
        if effect.isInPlaceRemoval {
            itemRemovalRevision &+= 1
        }
        refreshRelativeTimes()
        refreshActiveDetailIfCloudOriginalUpgraded(fromUpdatedItems: items)

        if let spec = effect.startTailRefresh, let host {
            let request = TailRefreshRequest(
                firstPageItems: snapshot.items,
                spec: spec,
                searchText: searchText,
                kindFilter: selectedKind.map { [$0] } ?? [],
                tagId: selectedTagId,
                subscriptionEpoch: subscriptionEpoch
            )
            startTailRefresh(request: request, host: host)
        }

        if effect.shouldScrollToTop {
            scrollToTopAnimated = false
            scrollToTopToken &+= 1
        }
        if effect.shouldTriggerLoadMore {
            loadMoreIfNeeded()
        }
    }

    /// Requests the next page using `nextCursor` when scrolling to the bottom of the list.
    public func loadMoreIfNeeded() {
        guard let host else { return }
        let result = windowReducer.beginLoadMore(
            isSubscribed: isSubscribed,
            allowRetryFailedCursor: true
        )
        syncReducerState(result.state)

        switch result.decision {
        case .noop, .deferredUntilTailRefresh:
            return
        case let .retryTailRefresh(spec):
            guard let retryContext = tailRefreshRetryContext,
                  retryContext.spec == spec
            else {
                return
            }
            tailRefreshRetryContext = nil
            startTailRefresh(request: retryContext, host: host)
        case let .fetchPage(generation, revision, cursor):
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
                } catch {
                    let message = CrossPasteErrorFormatter.describe(error)
                    Task { @MainActor [weak self] in
                        guard let self, self.isSubscribed, self.subscriptionEpoch == epoch else { return }
                        let before = self.windowReducer.state()
                        let after = self.windowReducer.applyLoadMoreError(
                            expectedGeneration: generation,
                            expectedRevision: revision,
                            failedCursor: nil
                        )
                        self.syncReducerState(after)
                        if before.currentGeneration == generation && before.lastAppliedRevision == revision {
                            self.bannerMessage = message
                        }
                    }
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
        let pageKeys = page.items.map { HistoryItemKey(id: $0.id, createdAtMs: $0.createdAtMs) }
        let effect = windowReducer.applyNextPage(
            pageGeneration: page.queryGeneration,
            expectedGeneration: expectedGeneration,
            expectedRevision: expectedRevision,
            expectedCursor: expectedCursor,
            pageItems: pageKeys,
            nextCursor: page.nextCursor,
            hasMore: page.hasMore
        )
        syncReducerState(effect.state)
        guard effect.applied else { return }

        if !effect.appendedPageIndices.isEmpty {
            let newItems = effect.appendedPageIndices.map { page.items[Int($0)] }
            items.append(contentsOf: newItems)
            appendRelativeTimes(for: newItems)
        }
    }

    /// Selects a card matching Kotlin `PasteSelectionViewModel.clickSelectedIndex`:
    /// - Without `Shift`: replaces selection with `[pasteId]`.
    /// - With `Shift`: toggles `pasteId` in ordered selection, preserving click order and never
    ///   removing the last remaining selected card.
    public func select(pasteId: Int64, isShiftPressed: Bool = false) {
        guard items.contains(where: { $0.id == pasteId }) else { return }
        let effect = windowReducer.clickSelect(pasteId: pasteId, isShiftPressed: isShiftPressed)
        syncReducerState(effect.state)
        if effect.shouldScrollIntoView {
            requestScrollToSelection(pasteId)
        }
    }

    /// Resets multi-selection back to the first item after pasting (matching Kotlin
    /// `PasteSelectionViewModel.toPaste()`).
    public func clearSelectionAfterPaste() {
        syncReducerState(windowReducer.resetSelectionToFirst().state)
    }

    /// Moves selection by `delta` matching Kotlin `selectPrev` / `selectNext`:
    /// when multiple items are selected, stepping backward starts from `minIndex - 1` and stepping
    /// forward starts from `maxIndex + 1`, collapsing to a single selection.
    public func moveSelection(delta: Int) {
        let clampedDelta = Int32(clamping: delta)
        let effect = windowReducer.moveSelection(delta: clampedDelta)
        syncReducerState(effect.state)
        if effect.shouldScrollIntoView, let target = effect.state.selectedId {
            requestScrollToSelection(target)
        }
    }

    /// Returns `true` when `nextItems` removes at least one item from `previousItems` without
    /// prepending a brand-new item at index 0 (e.g., deleting a clipboard item in place).
    static func isInPlaceRemoval(
        previousItems: [PasteCardViewModel],
        nextItems: [PasteCardViewModel]
    ) -> Bool {
        isHistoryInPlaceRemoval(
            previousIds: previousItems.map(\.id),
            nextIds: nextItems.map(\.id)
        )
    }

    private func startTailRefresh(request: TailRefreshRequest, host: AppHostProtocol) {
        tailRefreshExecutor.enqueue(
            request: request,
            host: host,
            pageLimit: pageSize
        ) { [weak self] req, token, succeeded, collected, cursor, more in
            guard let self,
                  !token.isCancelled,
                  self.isSubscribed,
                  self.subscriptionEpoch == req.subscriptionEpoch
            else {
                return
            }

            let firstKeys = req.firstPageItems.map { HistoryItemKey(id: $0.id, createdAtMs: $0.createdAtMs) }
            let collectedKeys = collected.map { HistoryItemKey(id: $0.id, createdAtMs: $0.createdAtMs) }
            let effect = self.windowReducer.applyTailRefreshResult(
                request: req.spec,
                succeeded: succeeded,
                firstPageItems: firstKeys,
                collectedItems: collectedKeys,
                nextCursor: cursor,
                hasMore: more
            )
            guard effect.applied else { return }

            self.syncReducerState(effect.state)
            if effect.succeeded {
                self.tailRefreshRetryContext = nil
                let dedupedTail = effect.dedupedCollectedIndices.map { collected[Int($0)] }
                self.items = req.firstPageItems + dedupedTail
                if effect.isInPlaceRemoval {
                    self.itemRemovalRevision &+= 1
                }
                self.refreshRelativeTimes()
                self.refreshActiveDetailIfCloudOriginalUpgraded(fromUpdatedItems: self.items)

                if effect.shouldTriggerLoadMore {
                    self.loadMoreIfNeeded()
                }
            } else {
                // Keep the unreconciled refresh context so the next load-more reconciles the tail
                // first instead of appending from the stale pre-refresh cursor.
                self.tailRefreshRetryContext = req
            }
        }
    }

    private func requestScrollToSelection(_ pasteId: Int64) {
        nextSelectionScrollToken &+= 1
        scrollToSelectionRequest = SelectionScrollRequest(
            token: nextSelectionScrollToken,
            pasteId: pasteId
        )
    }
}
