import CrossPasteCore
import CrossPasteFFI
import Foundation
import XCTest

final class HistoryStoreTests: XCTestCase {
    @MainActor
    func testHistoryStoreDropsStaleGenerationsAndPreservesSelectionById() {
        let store = HistoryStore(pageSize: 20)
        store.updateSearchText("abc")
        let gen = store.currentGeneration

        let snap1 = HistorySnapshot(
            revision: 1,
            queryGeneration: gen,
            items: [makeTestCard(id: 10, preview: "first"), makeTestCard(id: 20, preview: "second")],
            nextCursor: HistoryCursor(createdAtMs: 1_700_000_000_020, id: 20),
            hasMore: true
        )
        store.applySnapshot(snap1)
        XCTAssertEqual(store.items.map(\.id), [10, 20])
        XCTAssertEqual(store.selectedPasteId, 10)

        store.select(pasteId: 20)
        XCTAssertEqual(store.selectedPasteId, 20)

        // A stale snapshot from an older generation must be ignored.
        let stale = HistorySnapshot(
            revision: 99,
            queryGeneration: gen - 1,
            items: [makeTestCard(id: 999, preview: "stale")],
            nextCursor: nil,
            hasMore: false
        )
        store.applySnapshot(stale)
        XCTAssertEqual(store.items.map(\.id), [10, 20])
        XCTAssertEqual(store.selectedPasteId, 20)

        // A newer revision inserting a new item at top must keep id=20 selected.
        let snap2 = HistorySnapshot(
            revision: 2,
            queryGeneration: gen,
            items: [makeTestCard(id: 30, preview: "newest"), makeTestCard(id: 10, preview: "first"), makeTestCard(id: 20, preview: "second")],
            nextCursor: HistoryCursor(createdAtMs: 1_700_000_000_020, id: 20),
            hasMore: true
        )
        store.applySnapshot(snap2)
        XCTAssertEqual(store.items.map(\.id), [30, 10, 20])
        XCTAssertEqual(store.selectedPasteId, 20)
    }

    @MainActor
    func testHistoryStorePaginationDeduplicatesAndStaysContiguousOnLiveRefresh() {
        let store = HistoryStore(pageSize: 2)
        store.submitCurrentQuery()
        let gen = store.currentGeneration

        store.applySnapshot(HistorySnapshot(
            revision: 1,
            queryGeneration: gen,
            items: [makeTestCard(id: 30), makeTestCard(id: 20)],
            nextCursor: HistoryCursor(createdAtMs: 1_700_000_000_020, id: 20),
            hasMore: true
        ))

        // Append second page containing an overlapping id (20) and a new id (10).
        store.applyNextPage(
            HistorySnapshot(
                revision: 2,
                queryGeneration: gen,
                items: [makeTestCard(id: 20), makeTestCard(id: 10)],
                nextCursor: nil,
                hasMore: false
            ),
            expectedGeneration: gen
        )
        XCTAssertEqual(store.items.map(\.id), [30, 20, 10])
        XCTAssertFalse(store.hasMore)

        // Select id=20 (the last item of page 1).
        store.select(pasteId: 20)
        XCTAssertEqual(store.selectedPasteId, 20)

        // Live refresh adds id=40 at top, pushing id=20 off page 1.
        // The loaded window must remain contiguous [40, 30, 20, 10] and keep id=20 selected.
        store.applySnapshot(HistorySnapshot(
            revision: 3,
            queryGeneration: gen,
            items: [makeTestCard(id: 40), makeTestCard(id: 30)],
            nextCursor: HistoryCursor(createdAtMs: 1_700_000_000_030, id: 30),
            hasMore: true
        ))
        XCTAssertEqual(store.items.map(\.id), [40, 30, 20, 10])
        XCTAssertEqual(store.selectedPasteId, 20)
    }

    @MainActor
    func testHistoryStoreGatesSelectedCardWhileQuerySnapshotIsStale() {
        let store = HistoryStore(pageSize: 20)
        store.submitCurrentQuery()
        let gen1 = store.currentGeneration
        XCTAssertFalse(store.isSnapshotCurrent)
        XCTAssertNil(store.selectedCard)

        store.applySnapshot(HistorySnapshot(
            revision: 1,
            queryGeneration: gen1,
            items: [makeTestCard(id: 10, preview: "alpha")],
            nextCursor: nil,
            hasMore: false
        ))
        XCTAssertTrue(store.isSnapshotCurrent)
        XCTAssertEqual(store.selectedCard?.id, 10)

        // Changing the search text invalidates the displayed snapshot until the new generation arrives.
        store.updateSearchText("beta")
        XCTAssertFalse(store.isSnapshotCurrent)
        XCTAssertNil(store.selectedCard)

        let gen2 = store.currentGeneration
        store.applySnapshot(HistorySnapshot(
            revision: 2,
            queryGeneration: gen2,
            items: [makeTestCard(id: 20, preview: "beta")],
            nextCursor: nil,
            hasMore: false
        ))
        XCTAssertTrue(store.isSnapshotCurrent)
        XCTAssertEqual(store.selectedCard?.id, 20)
    }

    @MainActor
    func testHistoryStoreHandlesHighFrequencyRevisionBurstInOrder() {
        let store = HistoryStore(pageSize: 50)
        store.submitCurrentQuery()
        let gen = store.currentGeneration

        // Simulate 100 rapid captures arriving in order plus an out-of-order older revision.
        for rev in UInt64(1)...UInt64(100) {
            store.applySnapshot(HistorySnapshot(
                revision: rev,
                queryGeneration: gen,
                items: [makeTestCard(id: Int64(rev), preview: "burst-\(rev)")],
                nextCursor: nil,
                hasMore: false
            ))
        }
        // Out-of-order older revision must be discarded.
        store.applySnapshot(HistorySnapshot(
            revision: 42,
            queryGeneration: gen,
            items: [makeTestCard(id: 42, preview: "out-of-order")],
            nextCursor: nil,
            hasMore: false
        ))

        XCTAssertEqual(store.lastAppliedRevision, 100)
        XCTAssertEqual(store.items.map(\.id), [100])
        XCTAssertEqual(store.items.first?.preview, "burst-100")
    }

    @MainActor
    func testOverlappingLoadMoreDuringTailRefreshDefersAndAvoidsGap() async throws {
        let host = FakeAppHost()
        let store = HistoryStore(pageSize: 2)
        store.activateSubscription(host: host)
        let gen = store.currentGeneration

        // Initial loaded window: [50, 40, 30, 20] with more items after 20.
        store.applySnapshot(HistorySnapshot(
            revision: 1,
            queryGeneration: gen,
            items: [makeTestCard(id: 50), makeTestCard(id: 40)],
            nextCursor: HistoryCursor(createdAtMs: 1_700_000_000_040, id: 40),
            hasMore: true
        ))
        store.applyNextPage(
            HistorySnapshot(
                revision: 1,
                queryGeneration: gen,
                items: [makeTestCard(id: 30), makeTestCard(id: 20)],
                nextCursor: HistoryCursor(createdAtMs: 1_700_000_000_020, id: 20),
                hasMore: true
            ),
            expectedGeneration: gen,
            expectedRevision: 1,
            expectedCursor: HistoryCursor(createdAtMs: 1_700_000_000_040, id: 40)
        )
        XCTAssertEqual(store.items.map(\.id), [50, 40, 30, 20])

        // Database now has backfilled item 35: [50, 40, 35, 30, 20, 10, 5].
        let refreshEntered = DispatchSemaphore(value: 0)
        let releaseRefresh = DispatchSemaphore(value: 0)
        let allRows: [Int64] = [50, 40, 35, 30, 20, 10, 5]

        host.pageHandler = { query in
            if query.after?.id == 40 {
                refreshEntered.signal()
                _ = releaseRefresh.wait(timeout: .now() + .seconds(2))
            }
            let afterId = query.after?.id ?? Int64.max
            let filtered = allRows.filter { $0 < afterId }
            let slice = Array(filtered.prefix(Int(query.limit)))
            let hasMore = filtered.count > slice.count
            let nextCursor = hasMore ? slice.last.map { HistoryCursor(createdAtMs: 1_700_000_000_000 + $0, id: $0) } : nil
            return HistorySnapshot(
                revision: 2,
                queryGeneration: query.generation,
                items: slice.map { makeTestCard(id: $0) },
                nextCursor: nextCursor,
                hasMore: hasMore
            )
        }

        // Live refresh arrives for rev 2 and starts refreshing the cached tail after 40.
        store.applySnapshot(HistorySnapshot(
            revision: 2,
            queryGeneration: gen,
            items: [makeTestCard(id: 50), makeTestCard(id: 40)],
            nextCursor: HistoryCursor(createdAtMs: 1_700_000_000_040, id: 40),
            hasMore: true
        ))
        XCTAssertEqual(refreshEntered.wait(timeout: .now() + .seconds(2)), .success)

        // User scrolls to bottom while tail refresh is in flight.
        store.loadMoreIfNeeded()
        releaseRefresh.signal()

        // Wait until the deferred load-more completes against the reconciled cursor (30).
        for _ in 0..<100 where store.items.map(\.id) != [50, 40, 35, 30, 20, 10] {
            try await Task.sleep(for: .milliseconds(10))
        }

        XCTAssertEqual(store.items.map(\.id), [50, 40, 35, 30, 20, 10])
        XCTAssertTrue(store.hasMore)
    }

    @MainActor
    func testInFlightLoadMoreInvalidatedByLiveRefreshRetriesWithoutTruncationOrGap() async throws {
        let host = FakeAppHost()
        let store = HistoryStore(pageSize: 2)
        store.activateSubscription(host: host)
        let gen = store.currentGeneration

        // Initial loaded window: [50, 40, 30, 20] at rev 1.
        store.applySnapshot(HistorySnapshot(
            revision: 1,
            queryGeneration: gen,
            items: [makeTestCard(id: 50), makeTestCard(id: 40)],
            nextCursor: HistoryCursor(createdAtMs: 1_700_000_000_040, id: 40),
            hasMore: true
        ))
        store.applyNextPage(
            HistorySnapshot(
                revision: 1,
                queryGeneration: gen,
                items: [makeTestCard(id: 30), makeTestCard(id: 20)],
                nextCursor: HistoryCursor(createdAtMs: 1_700_000_000_020, id: 20),
                hasMore: true
            ),
            expectedGeneration: gen,
            expectedRevision: 1,
            expectedCursor: HistoryCursor(createdAtMs: 1_700_000_000_040, id: 40)
        )

        let staleLoadEntered = DispatchSemaphore(value: 0)
        let releaseStaleLoad = DispatchSemaphore(value: 0)
        let allRows: [Int64] = [50, 40, 35, 30, 20, 10, 5]

        host.pageHandler = { query in
            if query.after?.id == 20 {
                staleLoadEntered.signal()
                _ = releaseStaleLoad.wait(timeout: .now() + .seconds(2))
            }
            let afterId = query.after?.id ?? Int64.max
            let filtered = allRows.filter { $0 < afterId }
            let slice = Array(filtered.prefix(Int(query.limit)))
            let hasMore = filtered.count > slice.count
            let nextCursor = hasMore ? slice.last.map { HistoryCursor(createdAtMs: 1_700_000_000_000 + $0, id: $0) } : nil
            return HistorySnapshot(
                revision: 2,
                queryGeneration: query.generation,
                items: slice.map { makeTestCard(id: $0) },
                nextCursor: nextCursor,
                hasMore: hasMore
            )
        }

        // Start load-more at rev 1 (cursor 20) BEFORE live refresh arrives.
        store.loadMoreIfNeeded()
        XCTAssertEqual(staleLoadEntered.wait(timeout: .now() + .seconds(2)), .success)

        // Live refresh (rev 2) arrives while rev 1 load-more is still in flight.
        store.applySnapshot(HistorySnapshot(
            revision: 2,
            queryGeneration: gen,
            items: [makeTestCard(id: 50), makeTestCard(id: 40)],
            nextCursor: HistoryCursor(createdAtMs: 1_700_000_000_040, id: 40),
            hasMore: true
        ))

        // Release the stale rev-1 load-more (which returns [10, 5]) so it races with tail refresh.
        releaseStaleLoad.signal()

        // Final window must have [50, 40, 35, 30, 20, 10] with no skipped 20 and no truncation.
        for _ in 0..<100 where store.items.map(\.id) != [50, 40, 35, 30, 20, 10] {
            try await Task.sleep(for: .milliseconds(10))
        }

        XCTAssertEqual(store.items.map(\.id), [50, 40, 35, 30, 20, 10])
        XCTAssertTrue(store.hasMore)
    }

    @MainActor
    func testFailedTailRefreshDoesNotAppendFromStaleCursorAndRecoversOnRetry() async throws {
        let host = FakeAppHost()
        let store = HistoryStore(pageSize: 2)
        store.activateSubscription(host: host)
        let gen = store.currentGeneration

        // Initial loaded window: [50, 40, 30, 20] at rev 1.
        store.applySnapshot(HistorySnapshot(
            revision: 1,
            queryGeneration: gen,
            items: [makeTestCard(id: 50), makeTestCard(id: 40)],
            nextCursor: HistoryCursor(createdAtMs: 1_700_000_000_040, id: 40),
            hasMore: true
        ))
        store.applyNextPage(
            HistorySnapshot(
                revision: 1,
                queryGeneration: gen,
                items: [makeTestCard(id: 30), makeTestCard(id: 20)],
                nextCursor: HistoryCursor(createdAtMs: 1_700_000_000_020, id: 20),
                hasMore: true
            ),
            expectedGeneration: gen,
            expectedRevision: 1,
            expectedCursor: HistoryCursor(createdAtMs: 1_700_000_000_040, id: 40)
        )

        let state = LockedBox<(failFirstRefresh: Bool, queriedAfterIds: [Int64])>((true, []))
        let refreshAttempted = DispatchSemaphore(value: 0)
        let releaseFirstAttempt = DispatchSemaphore(value: 0)
        let allRows: [Int64] = [50, 40, 35, 30, 20, 10, 5]

        host.pageHandler = { query in
            let afterId = query.after?.id ?? Int64.max
            let shouldFail: Bool = state.withLock { box in
                box.queriedAfterIds.append(afterId)
                if box.failFirstRefresh && afterId == 40 {
                    box.failFirstRefresh = false
                    return true
                }
                return false
            }

            if shouldFail {
                refreshAttempted.signal()
                _ = releaseFirstAttempt.wait(timeout: .now() + .seconds(2))
                throw CrossPasteError.Database(message: "transient read error")
            }

            let filtered = allRows.filter { $0 < afterId }
            let slice = Array(filtered.prefix(Int(query.limit)))
            let hasMore = filtered.count > slice.count
            let nextCursor = hasMore ? slice.last.map { HistoryCursor(createdAtMs: 1_700_000_000_000 + $0, id: $0) } : nil
            return HistorySnapshot(
                revision: 2,
                queryGeneration: query.generation,
                items: slice.map { makeTestCard(id: $0) },
                nextCursor: nextCursor,
                hasMore: hasMore
            )
        }

        // Trigger live refresh (rev 2) that fails on the first tail read after 40.
        store.applySnapshot(HistorySnapshot(
            revision: 2,
            queryGeneration: gen,
            items: [makeTestCard(id: 50), makeTestCard(id: 40)],
            nextCursor: HistoryCursor(createdAtMs: 1_700_000_000_040, id: 40),
            hasMore: true
        ))
        XCTAssertEqual(refreshAttempted.wait(timeout: .now() + .seconds(2)), .success)

        // Defer a load-more while the failing refresh is in flight.
        store.loadMoreIfNeeded()
        releaseFirstAttempt.signal()
        try await Task.sleep(for: .milliseconds(40))

        // Must NOT have queried from stale cursor 20 or appended [10, 5].
        let idsAfterFailure = state.withLock { $0.queriedAfterIds }
        XCTAssertFalse(idsAfterFailure.contains(20), "Stale cursor 20 must not be queried after failed tail refresh")
        XCTAssertEqual(store.items.map(\.id), [50, 40, 30, 20])

        // Next load-more reconciles the failed tail refresh first, then loads [20, 10] after 30.
        store.loadMoreIfNeeded()
        for _ in 0..<100 where store.items.map(\.id) != [50, 40, 35, 30, 20, 10] {
            try await Task.sleep(for: .milliseconds(10))
        }

        XCTAssertEqual(store.items.map(\.id), [50, 40, 35, 30, 20, 10])
        XCTAssertTrue(store.hasMore)
    }

    @MainActor
    func testNewSearchIsNotBlockedBehindObsoleteTailReadsAndCancelsRemainingPages() async throws {
        let host = FakeAppHost()
        let store = HistoryStore(pageSize: 2)
        store.activateSubscription(host: host)
        let gen = store.currentGeneration

        // Wait until subscribeHistory attaches the handle.
        for _ in 0..<100 where host.activeSubscriptionHandle == nil {
            try await Task.sleep(for: .milliseconds(5))
        }
        let handle = try XCTUnwrap(host.activeSubscriptionHandle)
        try await Task.sleep(for: .milliseconds(20))

        // Load 4 pages: [80, 70], [60, 50], [40, 30], [20, 10] -> tail refresh needs 3 page reads.
        store.applySnapshot(HistorySnapshot(
            revision: 1,
            queryGeneration: gen,
            items: [makeTestCard(id: 80), makeTestCard(id: 70)],
            nextCursor: HistoryCursor(createdAtMs: 1_700_000_000_070, id: 70),
            hasMore: true
        ))
        store.applyNextPage(
            HistorySnapshot(
                revision: 1,
                queryGeneration: gen,
                items: [makeTestCard(id: 60), makeTestCard(id: 50)],
                nextCursor: HistoryCursor(createdAtMs: 1_700_000_000_050, id: 50),
                hasMore: true
            ),
            expectedGeneration: gen,
            expectedRevision: 1,
            expectedCursor: HistoryCursor(createdAtMs: 1_700_000_000_070, id: 70)
        )
        store.applyNextPage(
            HistorySnapshot(
                revision: 1,
                queryGeneration: gen,
                items: [makeTestCard(id: 40), makeTestCard(id: 30)],
                nextCursor: HistoryCursor(createdAtMs: 1_700_000_000_030, id: 30),
                hasMore: true
            ),
            expectedGeneration: gen,
            expectedRevision: 1,
            expectedCursor: HistoryCursor(createdAtMs: 1_700_000_000_050, id: 50)
        )
        store.applyNextPage(
            HistorySnapshot(
                revision: 1,
                queryGeneration: gen,
                items: [makeTestCard(id: 20), makeTestCard(id: 10)],
                nextCursor: nil,
                hasMore: false
            ),
            expectedGeneration: gen,
            expectedRevision: 1,
            expectedCursor: HistoryCursor(createdAtMs: 1_700_000_000_030, id: 30)
        )

        let firstPageEntered = DispatchSemaphore(value: 0)
        let releaseFirstPage = DispatchSemaphore(value: 0)
        let readCounter = LockedBox<Int>(0)

        host.pageHandler = { query in
            let currentCount = readCounter.withLock { count -> Int in
                count += 1
                return count
            }

            if currentCount == 1 {
                firstPageEntered.signal()
                _ = releaseFirstPage.wait(timeout: .now() + .seconds(2))
            }
            let afterId = query.after?.id ?? 70
            let next1 = afterId - 10
            let next2 = afterId - 20
            return HistorySnapshot(
                revision: 2,
                queryGeneration: query.generation,
                items: [makeTestCard(id: next1), makeTestCard(id: next2)],
                nextCursor: HistoryCursor(createdAtMs: 1_700_000_000_000 + next2, id: next2),
                hasMore: true
            )
        }

        // Start live tail refresh (blocked on 1st of 3 page reads).
        store.applySnapshot(HistorySnapshot(
            revision: 2,
            queryGeneration: gen,
            items: [makeTestCard(id: 80), makeTestCard(id: 70)],
            nextCursor: HistoryCursor(createdAtMs: 1_700_000_000_070, id: 70),
            hasMore: true
        ))
        XCTAssertEqual(firstPageEntered.wait(timeout: .now() + .seconds(2)), .success)

        // Enter a new search term while the 1st tail read is still blocked.
        let searchDelivered = DispatchSemaphore(value: 0)
        handle.onSetQuery = { query in
            if query.searchText == "urgent" {
                searchDelivered.signal()
            }
        }
        store.updateSearchText("urgent")

        // setQuery must reach Rust immediately without waiting for releaseFirstPage!
        XCTAssertEqual(searchDelivered.wait(timeout: .now() + .seconds(1)), .success)

        // Now release the blocked 1st tail read; the remaining 2 obsolete page reads must NOT run.
        releaseFirstPage.signal()
        try await Task.sleep(for: .milliseconds(40))

        let finalReadCount = readCounter.withLock { $0 }
        XCTAssertEqual(finalReadCount, 1, "Obsolete tail refresh must stop immediately after cancellation")
    }

    @MainActor
    func testDeactivateSubscriptionInvalidatesInFlightTailRefresh() async throws {
        let host = FakeAppHost()
        let store = HistoryStore(pageSize: 2)
        store.activateSubscription(host: host)
        let gen = store.currentGeneration

        store.applySnapshot(HistorySnapshot(
            revision: 1,
            queryGeneration: gen,
            items: [makeTestCard(id: 50), makeTestCard(id: 40)],
            nextCursor: HistoryCursor(createdAtMs: 1_700_000_000_040, id: 40),
            hasMore: true
        ))
        store.applyNextPage(
            HistorySnapshot(
                revision: 1,
                queryGeneration: gen,
                items: [makeTestCard(id: 30), makeTestCard(id: 20)],
                nextCursor: HistoryCursor(createdAtMs: 1_700_000_000_020, id: 20),
                hasMore: true
            ),
            expectedGeneration: gen,
            expectedRevision: 1,
            expectedCursor: HistoryCursor(createdAtMs: 1_700_000_000_040, id: 40)
        )

        let refreshEntered = DispatchSemaphore(value: 0)
        let releaseRefresh = DispatchSemaphore(value: 0)

        host.pageHandler = { query in
            refreshEntered.signal()
            _ = releaseRefresh.wait(timeout: .now() + .seconds(2))
            return HistorySnapshot(
                revision: 2,
                queryGeneration: query.generation,
                items: [makeTestCard(id: 35), makeTestCard(id: 30)],
                nextCursor: HistoryCursor(createdAtMs: 1_700_000_000_030, id: 30),
                hasMore: true
            )
        }

        store.applySnapshot(HistorySnapshot(
            revision: 2,
            queryGeneration: gen,
            items: [makeTestCard(id: 50), makeTestCard(id: 40)],
            nextCursor: HistoryCursor(createdAtMs: 1_700_000_000_040, id: 40),
            hasMore: true
        ))
        XCTAssertEqual(refreshEntered.wait(timeout: .now() + .seconds(2)), .success)
        let itemsBeforeClose = store.items.map(\.id)

        // Close panel / deactivate subscription while tail refresh is in flight.
        store.deactivateSubscription()
        releaseRefresh.signal()
        try await Task.sleep(for: .milliseconds(50))

        // Closed store must not be mutated by the invalidated tail refresh.
        XCTAssertFalse(store.isSubscribed)
        XCTAssertEqual(store.items.map(\.id), itemsBeforeClose)
    }

    @MainActor
    func testHistoryStoreFiltersByKindAndTagOpensDetailAndDeletesPaste() async throws {
        let host = FakeAppHost()
        host.tagsValue = [PasteTagViewModel(id: 7, name: "Work", color: 0xFF3B_82F6, sortOrder: 1)]
        let store = HistoryStore(pageSize: 10)
        store.activateSubscription(host: host)
        try await Task.sleep(for: .milliseconds(40))

        XCTAssertEqual(store.tags.map(\.name), ["Work"])

        store.selectKind(.image)
        store.toggleTagFilter(7)
        try await Task.sleep(for: .milliseconds(40))

        let lastQuery = host.activeSubscriptionHandle?.queries.last
        XCTAssertEqual(lastQuery?.kindFilter, [.image])
        XCTAssertEqual(lastQuery?.tagId, 7)

        store.openDetail(pasteId: 42)
        try await Task.sleep(for: .milliseconds(40))
        XCTAssertEqual(store.activeDetail?.id, 42)
        XCTAssertEqual(store.activeDetail?.fullText, "full detail 42")

        store.deletePaste(pasteId: 42)
        try await Task.sleep(for: .milliseconds(40))
        XCTAssertEqual(host.deletedPasteIds, [42])
        XCTAssertNil(store.activeDetail)
    }

    @MainActor
    func testInFlightDetailDoesNotWriteBackAfterDeactivateSubscription() async throws {
        let host = FakeAppHost()
        let detailEntered = DispatchSemaphore(value: 0)
        let releaseDetail = DispatchSemaphore(value: 0)
        host.detailHandler = { pasteId in
            detailEntered.signal()
            _ = releaseDetail.wait(timeout: .now() + .seconds(2))
            return PasteDetailViewModel(
                id: pasteId,
                createdAtMs: 1_700_000_000_000,
                kind: .text,
                title: nil,
                sourceApp: "Notes",
                sourceIconPath: nil,
                fullText: "late detail",
                html: nil,
                rtf: nil,
                url: nil,
                urlTitle: nil,
                colorArgb: nil,
                imagePath: nil,
                imageWidth: nil,
                imageHeight: nil,
                filePaths: [],
                sizeBytes: 11,
                favorite: false,
                isRemote: false,
                tagIds: []
            )
        }

        let store = HistoryStore(pageSize: 10)
        store.activateSubscription(host: host)
        try await Task.sleep(for: .milliseconds(30))

        store.openDetail(pasteId: 42)
        XCTAssertEqual(detailEntered.wait(timeout: .now() + .seconds(2)), .success)

        store.deactivateSubscription()
        releaseDetail.signal()
        try await Task.sleep(for: .milliseconds(50))

        XCTAssertNil(store.activeDetail)
        XCTAssertFalse(store.isLoadingDetail)
    }

    @MainActor
    func testSlowDetailReadDoesNotBlockSearchSubmission() async throws {
        let host = FakeAppHost()
        let detailEntered = DispatchSemaphore(value: 0)
        let releaseDetail = DispatchSemaphore(value: 0)
        let queryArrived = DispatchSemaphore(value: 0)
        host.detailHandler = { pasteId in
            detailEntered.signal()
            _ = releaseDetail.wait(timeout: .now() + .seconds(2))
            return PasteDetailViewModel(
                id: pasteId,
                createdAtMs: 1_700_000_000_000,
                kind: .text,
                title: nil,
                sourceApp: nil,
                sourceIconPath: nil,
                fullText: "slow",
                html: nil,
                rtf: nil,
                url: nil,
                urlTitle: nil,
                colorArgb: nil,
                imagePath: nil,
                imageWidth: nil,
                imageHeight: nil,
                filePaths: [],
                sizeBytes: 4,
                favorite: false,
                isRemote: false,
                tagIds: []
            )
        }

        let store = HistoryStore(pageSize: 10)
        store.activateSubscription(host: host)
        try await Task.sleep(for: .milliseconds(30))
        host.activeSubscriptionHandle?.onSetQuery = { query in
            if query.searchText == "fast" {
                queryArrived.signal()
            }
        }

        store.openDetail(pasteId: 42)
        XCTAssertEqual(detailEntered.wait(timeout: .now() + .seconds(2)), .success)

        store.updateSearchText("fast")
        XCTAssertEqual(queryArrived.wait(timeout: .now() + .seconds(1)), .success)
        releaseDetail.signal()
    }

    @MainActor
    func testDeletingPasteCancelsInFlightDetailPreview() async throws {
        let host = FakeAppHost()
        let detailEntered = DispatchSemaphore(value: 0)
        let releaseDetail = DispatchSemaphore(value: 0)
        host.detailHandler = { pasteId in
            detailEntered.signal()
            _ = releaseDetail.wait(timeout: .now() + .seconds(2))
            return PasteDetailViewModel(
                id: pasteId,
                createdAtMs: 1_700_000_000_000,
                kind: .text,
                title: nil,
                sourceApp: "Notes",
                sourceIconPath: nil,
                fullText: "deleted detail",
                html: nil,
                rtf: nil,
                url: nil,
                urlTitle: nil,
                colorArgb: nil,
                imagePath: nil,
                imageWidth: nil,
                imageHeight: nil,
                filePaths: [],
                sizeBytes: 14,
                favorite: false,
                isRemote: false,
                tagIds: []
            )
        }

        let store = HistoryStore(pageSize: 10)
        store.activateSubscription(host: host)
        try await Task.sleep(for: .milliseconds(30))

        store.openDetail(pasteId: 42)
        XCTAssertEqual(detailEntered.wait(timeout: .now() + .seconds(2)), .success)

        store.deletePaste(pasteId: 42)
        releaseDetail.signal()
        try await Task.sleep(for: .milliseconds(80))

        XCTAssertEqual(host.deletedPasteIds, [42])
        XCTAssertNil(store.activeDetail)
        XCTAssertFalse(store.isLoadingDetail)
    }

    @MainActor
    func testTitleEditCommitterSerializesAndHandlesBlankRevertAndFailureRetry() {
        let committer = TitleEditCommitter()
        var reverted = false
        committer.commit(
            text: "   ",
            originalTitle: "Text",
            updateName: { _, _ in XCTFail("blank title must not invoke updateName") },
            onRevert: { reverted = true },
            onSaved: { _ in XCTFail("blank title must not save") },
            onFailure: { XCTFail("blank title must not fail") }
        )
        XCTAssertTrue(reverted)

        // Single in-flight commit ignores duplicate requests; failure unlocks for retry.
        var invocations = 0
        var pendingCompletion: (@MainActor (Bool) -> Void)?
        var failedCount = 0
        var savedValue: String?

        committer.commit(
            text: "Renamed",
            originalTitle: "Text",
            updateName: { _, done in
                invocations += 1
                pendingCompletion = done
            },
            onRevert: {},
            onSaved: { savedValue = $0 },
            onFailure: { failedCount += 1 }
        )
        committer.commit(
            text: "Renamed Again",
            originalTitle: "Text",
            updateName: { _, _ in invocations += 1 },
            onRevert: {},
            onSaved: { savedValue = $0 },
            onFailure: { failedCount += 1 }
        )
        XCTAssertEqual(invocations, 1)

        pendingCompletion?(false)
        XCTAssertEqual(failedCount, 1)
        XCTAssertNil(savedValue)

        // Unlocked after failure -> retry succeeds.
        committer.commit(
            text: "Renamed",
            originalTitle: "Text",
            updateName: { _, done in
                invocations += 1
                done(true)
            },
            onRevert: {},
            onSaved: { savedValue = $0 },
            onFailure: { failedCount += 1 }
        )
        XCTAssertEqual(invocations, 2)
        XCTAssertEqual(savedValue, "Renamed")
    }

    @MainActor
    func testHistoryStoreCutCancelCutUpdateTitleReorderTagsAndSyncToDevice() async throws {
        let host = FakeAppHost()
        host.tagsValue = [
            PasteTagViewModel(id: 1, name: "First", color: 0xFF3B_82F6, sortOrder: 1),
            PasteTagViewModel(id: 2, name: "Second", color: 0xFFEF_4444, sortOrder: 2),
        ]
        host.connectedDevicesValue = [
            ConnectedDeviceViewModel(appInstanceId: "peer-1", displayName: "MacBook Pro"),
        ]

        let store = HistoryStore(pageSize: 10)
        store.activateSubscription(host: host)
        try await Task.sleep(for: .milliseconds(50))

        XCTAssertEqual(store.connectedDevices.map(\.displayName), ["MacBook Pro"])

        store.reorderTags(orderedIds: [2, 1])
        try await Task.sleep(for: .milliseconds(50))
        XCTAssertEqual(host.reorderedTagIds, [[2, 1]])
        XCTAssertEqual(store.tags.map(\.id), [2, 1])

        let savedExpectation = expectation(description: "title updated")
        store.updatePasteTitle(pasteId: 10, title: "My Snippet") { ok in
            XCTAssertTrue(ok)
            savedExpectation.fulfill()
        }
        await fulfillment(of: [savedExpectation], timeout: 2.0)
        XCTAssertEqual(host.updatedTitles.first?.0, 10)
        XCTAssertEqual(host.updatedTitles.first?.1, "My Snippet")

        var notifications: [(String, NotificationMessageType)] = []
        store.onPushNotification = { title, type in
            notifications.append((title, type))
        }

        store.copyPaste(pasteId: 10)
        try await Task.sleep(for: .milliseconds(50))
        XCTAssertNil(store.bannerMessage)
        XCTAssertEqual(notifications.last?.0, store.localeStore.t("copy_successful"))
        XCTAssertEqual(notifications.last?.1, .success)

        store.cutPaste(pasteId: 10)
        try await Task.sleep(for: .milliseconds(50))
        XCTAssertEqual(host.cutPasteIds, [10])
        XCTAssertEqual(store.pendingCutPasteId, 10)
        XCTAssertNil(store.bannerMessage)
        XCTAssertEqual(notifications.count, 2)
        XCTAssertEqual(notifications.last?.0, store.localeStore.t("copy_successful"))
        XCTAssertEqual(notifications.last?.1, .success)

        store.cancelCut()
        try await Task.sleep(for: .milliseconds(50))
        XCTAssertEqual(host.cancelledCutIds, [10])
        XCTAssertNil(store.pendingCutPasteId)
        XCTAssertNil(store.bannerMessage)
        XCTAssertEqual(notifications.count, 2)

        store.syncPasteToDevice(pasteId: 10, device: host.connectedDevicesValue[0])
        try await Task.sleep(for: .milliseconds(50))
        XCTAssertEqual(host.syncedTargets.first?.0, 10)
        XCTAssertEqual(host.syncedTargets.first?.1, "peer-1")
        XCTAssertNil(store.bannerMessage)
        XCTAssertEqual(notifications.last?.0, "Sent to MacBook Pro")
        XCTAssertEqual(notifications.last?.1, .info)
    }

    @MainActor
    func testResetSearchClearsTextKindAndTagFilters() async throws {
        let host = FakeAppHost()
        let store = HistoryStore(pageSize: 10)
        store.activateSubscription(host: host)
        try await Task.sleep(for: .milliseconds(40))

        store.updateSearchText("query")
        store.selectKind(.image)
        store.toggleTagFilter(77)
        try await Task.sleep(for: .milliseconds(40))

        // Simulate filtered snapshot containing only ID 2.
        let filteredGen = store.currentGeneration
        store.applySnapshot(HistorySnapshot(
            revision: 1,
            queryGeneration: filteredGen,
            items: [makeTestCard(id: 2, preview: "filtered")],
            nextCursor: nil,
            hasMore: false
        ))
        XCTAssertEqual(store.selectedPasteId, 2)

        XCTAssertEqual(store.searchText, "query")
        XCTAssertEqual(store.selectedKind, .image)
        XCTAssertEqual(store.selectedTagId, 77)

        store.resetSearch()
        try await Task.sleep(for: .milliseconds(40))

        XCTAssertEqual(store.searchText, "")
        XCTAssertNil(store.selectedKind)
        XCTAssertNil(store.selectedTagId)
        XCTAssertNil(store.selectedPasteId)
        let lastQuery = host.activeSubscriptionHandle?.queries.last
        XCTAssertEqual(lastQuery?.searchText, "")
        XCTAssertEqual(lastQuery?.kindFilter, [])
        XCTAssertNil(lastQuery?.tagId)

        // When unfiltered snapshot [1, 2] arrives, selection must move to index 0 (ID 1), not keep stale ID 2.
        store.applySnapshot(HistorySnapshot(
            revision: 1,
            queryGeneration: store.currentGeneration,
            items: [makeTestCard(id: 1, preview: "newest"), makeTestCard(id: 2, preview: "filtered")],
            nextCursor: nil,
            hasMore: false
        ))
        XCTAssertEqual(store.selectedPasteId, 1)
        XCTAssertEqual(store.selectedCard?.id, 1)
    }
}
