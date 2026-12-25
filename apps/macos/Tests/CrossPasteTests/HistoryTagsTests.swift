import AppKit
import CrossPasteCore
import CrossPasteFFI
import Foundation
import SwiftUI
import XCTest

final class HistoryTagsTests: XCTestCase {
    @MainActor
    func testBlankRenameTagIsRejectedWithoutDeletingTag() async throws {
        let host = FakeAppHost()
        host.tagsValue = [PasteTagViewModel(id: 7, name: "Work", color: 0xFF3B_82F6, sortOrder: 1)]
        let store = HistoryStore(pageSize: 10)
        store.activateSubscription(host: host)
        try await Task.sleep(for: .milliseconds(30))

        store.renameTag(tagId: 7, name: "   ")
        try await Task.sleep(for: .milliseconds(40))

        XCTAssertEqual(host.tagsValue.map(\.name), ["Work"])
        XCTAssertEqual(store.tags.map(\.name), ["Work"])
    }

    @MainActor
    func testStaleTagRefreshDoesNotOverwriteDeletedTag() async throws {
        let host = FakeAppHost()
        let initialTag = PasteTagViewModel(id: 7, name: "Work", color: 0xFF3B_82F6, sortOrder: 1)
        host.tagsValue = [initialTag]

        let firstReadEntered = DispatchSemaphore(value: 0)
        let releaseFirstRead = DispatchSemaphore(value: 0)
        let callCount = LockedBox(0)

        host.listTagsHandler = {
            let call = callCount.withLock { count -> Int in
                count += 1
                return count
            }
            if call == 1 {
                firstReadEntered.signal()
                _ = releaseFirstRead.wait(timeout: .now() + .seconds(2))
                return [initialTag]
            }
            return host.tagsValue
        }

        let store = HistoryStore(pageSize: 10)
        store.activateSubscription(host: host)
        XCTAssertEqual(firstReadEntered.wait(timeout: .now() + .seconds(2)), .success)

        // Delete the tag while the initial refresh is still in flight.
        store.deleteTag(tagId: 7)
        releaseFirstRead.signal()
        try await Task.sleep(for: .milliseconds(80))

        XCTAssertTrue(store.tags.isEmpty)
    }

    @MainActor
    func testFailedTagCreateDoesNotDropEarlierSuccessfulTagRefresh() async throws {
        let host = FakeAppHost()
        let existing = PasteTagViewModel(id: 7, name: "Work", color: 0xFF3B_82F6, sortOrder: 1)
        host.tagsValue = [existing]

        let refreshEntered = DispatchSemaphore(value: 0)
        let releaseRefresh = DispatchSemaphore(value: 0)
        host.listTagsHandler = {
            refreshEntered.signal()
            _ = releaseRefresh.wait(timeout: .now() + .seconds(2))
            return [existing]
        }
        host.createTagHandler = { _, _ in
            throw CrossPasteError.Database(message: "simulated failure")
        }

        let store = HistoryStore(pageSize: 10)
        store.activateSubscription(host: host)
        XCTAssertEqual(refreshEntered.wait(timeout: .now() + .seconds(2)), .success)

        // Enqueue a failing createTag while initial refreshTags is still in flight.
        store.createTag(name: "Broken", color: 0)
        releaseRefresh.signal()
        try await Task.sleep(for: .milliseconds(80))

        XCTAssertEqual(store.tags.map(\.id), [7])
    }

    @MainActor
    func testRapidPasteTagTogglesExecuteInOrderOnDetail() async throws {
        let host = FakeAppHost()
        let linked = LockedBox<[Int64]>([])
        host.togglePasteTagHandler = { _, tagId in
            linked.withLock { ids in
                if let idx = ids.firstIndex(of: tagId) {
                    ids.remove(at: idx)
                } else {
                    ids.append(tagId)
                }
                return ids
            }
        }

        let store = HistoryStore(pageSize: 10)
        store.activateSubscription(host: host)
        try await Task.sleep(for: .milliseconds(30))

        store.openDetail(pasteId: 42)
        try await Task.sleep(for: .milliseconds(40))
        XCTAssertEqual(store.activeDetail?.id, 42)

        store.togglePasteTag(pasteId: 42, tagId: 1)
        store.togglePasteTag(pasteId: 42, tagId: 2)
        try await Task.sleep(for: .milliseconds(80))

        XCTAssertEqual(store.activeDetail?.tagIds, [1, 2])
    }

    @MainActor
    func testReopeningDetailWhileTagToggleInFlightReflectsCommittedTag() async throws {
        let host = FakeAppHost()
        let toggleEntered = DispatchSemaphore(value: 0)
        let releaseToggle = DispatchSemaphore(value: 0)
        let storedTags = LockedBox<[Int64]>([])

        host.togglePasteTagHandler = { _, tagId in
            toggleEntered.signal()
            _ = releaseToggle.wait(timeout: .now() + .seconds(2))
            return storedTags.withLock { ids in
                ids.append(tagId)
                return ids
            }
        }
        host.detailHandler = { pasteId in
            let snapshotTags = storedTags.withLock { $0 }
            return PasteDetailViewModel(
                id: pasteId,
                createdAtMs: 1_700_000_000_000,
                kind: .text,
                title: nil,
                sourceApp: "Notes",
                sourceIconPath: nil,
                fullText: "reopened detail",
                html: nil,
                rtf: nil,
                url: nil,
                urlTitle: nil,
                colorArgb: nil,
                imagePath: nil,
                imageWidth: nil,
                imageHeight: nil,
                filePaths: [],
                sizeBytes: 15,
                favorite: false,
                isRemote: false,
                tagIds: snapshotTags
            )
        }

        let store = HistoryStore(pageSize: 10)
        store.activateSubscription(host: host)
        try await Task.sleep(for: .milliseconds(30))

        store.openDetail(pasteId: 42)
        try await Task.sleep(for: .milliseconds(40))

        // Start a tag toggle, close the detail, and immediately reopen before the toggle commits.
        store.togglePasteTag(pasteId: 42, tagId: 7)
        XCTAssertEqual(toggleEntered.wait(timeout: .now() + .seconds(2)), .success)

        store.closeDetail()
        store.openDetail(pasteId: 42)
        try await Task.sleep(for: .milliseconds(40))
        // Reopened detail initially read stale pre-commit tags ([]).
        XCTAssertEqual(store.activeDetail?.tagIds, [])

        // Once the in-flight toggle commits, the reopened detail must update to [7].
        releaseToggle.signal()
        try await Task.sleep(for: .milliseconds(80))
        XCTAssertEqual(store.activeDetail?.tagIds, [7])
    }

    @MainActor
    func testReopeningPanelWhileTagToggleInFlightReflectsCommittedTag() async throws {
        let host = FakeAppHost()
        let toggleEntered = DispatchSemaphore(value: 0)
        let releaseToggle = DispatchSemaphore(value: 0)
        let storedTags = LockedBox<[Int64]>([])

        host.togglePasteTagHandler = { _, tagId in
            toggleEntered.signal()
            _ = releaseToggle.wait(timeout: .now() + .seconds(2))
            return storedTags.withLock { ids in
                ids.append(tagId)
                return ids
            }
        }
        host.detailHandler = { pasteId in
            let snapshotTags = storedTags.withLock { $0 }
            return PasteDetailViewModel(
                id: pasteId,
                createdAtMs: 1_700_000_000_000,
                kind: .text,
                title: nil,
                sourceApp: "Notes",
                sourceIconPath: nil,
                fullText: "panel reopened detail",
                html: nil,
                rtf: nil,
                url: nil,
                urlTitle: nil,
                colorArgb: nil,
                imagePath: nil,
                imageWidth: nil,
                imageHeight: nil,
                filePaths: [],
                sizeBytes: 21,
                favorite: false,
                isRemote: false,
                tagIds: snapshotTags
            )
        }

        let store = HistoryStore(pageSize: 10)
        store.activateSubscription(host: host)
        try await Task.sleep(for: .milliseconds(30))

        store.togglePasteTag(pasteId: 42, tagId: 7)
        XCTAssertEqual(toggleEntered.wait(timeout: .now() + .seconds(2)), .success)

        // Close the entire history panel, reopen it, and preview the same item before commit.
        store.deactivateSubscription()
        store.activateSubscription(host: host)
        store.openDetail(pasteId: 42)
        try await Task.sleep(for: .milliseconds(40))
        XCTAssertEqual(store.activeDetail?.tagIds, [])

        releaseToggle.signal()
        try await Task.sleep(for: .milliseconds(80))
        XCTAssertEqual(store.activeDetail?.tagIds, [7])
    }

    @MainActor
    func testPasteTagCheckmarkStateLoadsTogglesAndDeletes() async throws {
        let host = FakeAppHost()
        host.tagsValue = [
            PasteTagViewModel(id: 1, name: "Work", color: 0xFF2196F3, sortOrder: 0),
            PasteTagViewModel(id: 2, name: "Pin", color: 0xFF4CAF50, sortOrder: 1),
        ]
        host.getPasteTagsHandler = { pasteId in
            pasteId == 42 ? [1] : []
        }
        host.togglePasteTagHandler = { _, tagId in
            tagId == 2 ? [1, 2] : [2]
        }

        let store = HistoryStore(pageSize: 10)
        store.activateSubscription(host: host)
        try await Task.sleep(for: .milliseconds(30))

        XCTAssertEqual(store.pasteTagsState(for: 42), .loading)
        XCTAssertNil(store.linkedTagIds(for: 42))

        store.loadPasteTagsIfNeeded(pasteId: 42)
        try await Task.sleep(for: .milliseconds(40))
        XCTAssertEqual(store.pasteTagsState(for: 42), .loaded([1]))
        XCTAssertEqual(store.linkedTagIds(for: 42), [1])

        store.togglePasteTag(pasteId: 42, tagId: 2)
        try await Task.sleep(for: .milliseconds(40))
        XCTAssertEqual(store.pasteTagsState(for: 42), .loaded([1, 2]))

        store.deleteTag(tagId: 1)
        try await Task.sleep(for: .milliseconds(40))
        XCTAssertEqual(store.pasteTagsState(for: 42), .loaded([2]))

        store.deactivateSubscription()
        XCTAssertEqual(store.pasteTagsState(for: 42), .loading)
        XCTAssertNil(store.linkedTagIds(for: 42))
    }

    @MainActor
    func testPasteTagLoadFailureTransitionsToFailedAndRecoversOnRetry() async throws {
        let host = FakeAppHost()
        let shouldFail = LockedBox<Bool>(true)
        host.getPasteTagsHandler = { _ in
            if shouldFail.withLock({ $0 }) {
                throw NSError(domain: "CrossPasteTests", code: 1)
            }
            return [1]
        }

        let store = HistoryStore(pageSize: 10)
        store.activateSubscription(host: host)
        try await Task.sleep(for: .milliseconds(30))

        store.loadPasteTagsIfNeeded(pasteId: 42)
        try await Task.sleep(for: .milliseconds(40))
        XCTAssertEqual(store.pasteTagsState(for: 42), .failed)
        XCTAssertNil(store.linkedTagIds(for: 42))

        shouldFail.withLock { $0 = false }
        store.loadPasteTagsIfNeeded(pasteId: 42, forceRetry: true)
        try await Task.sleep(for: .milliseconds(40))
        XCTAssertEqual(store.pasteTagsState(for: 42), .loaded([1]))
    }

    @MainActor
    func testPasteTagLoadDoesNotPublishHistoryStoreObjectWillChangeButNotifiesObserver() async throws {
        let host = FakeAppHost()
        let callCount = LockedBox<Int>(0)
        host.getPasteTagsHandler = { _ in
            callCount.withLock { $0 += 1 }
            return [3, 5]
        }

        let store = HistoryStore(pageSize: 10)
        store.activateSubscription(host: host)
        try await Task.sleep(for: .milliseconds(30))

        var storePublishes = 0
        let cancellable = store.objectWillChange.sink { _ in
            storePublishes += 1
        }
        defer { cancellable.cancel() }

        var observedStates: [PasteTagsLoadState] = []
        let observerToken = store.observePasteTags(for: 42) { state in
            observedStates.append(state)
        }
        defer { store.removePasteTagsObserver(observerToken) }

        store.loadPasteTagsIfNeeded(pasteId: 42)
        try await Task.sleep(for: .milliseconds(40))

        XCTAssertEqual(callCount.withLock { $0 }, 1)
        XCTAssertEqual(store.pasteTagsState(for: 42), .loaded([3, 5]))
        XCTAssertEqual(observedStates, [.loaded([3, 5])])
        XCTAssertEqual(
            storePublishes,
            0,
            "Loading per-card tag memberships must not trigger HistoryStore.objectWillChange"
        )
    }

    func testTagDragReorderStateSwapsOnCenterCrossAndFinalizes() {
        let t1 = PasteTagViewModel(id: 1, name: "A", color: 0xFF00_00FF, sortOrder: 1)
        let t2 = PasteTagViewModel(id: 2, name: "B", color: 0xFF00_FF00, sortOrder: 2)
        let t3 = PasteTagViewModel(id: 3, name: "C", color: 0xFFFF_0000, sortOrder: 3)
        let persisted = [t1, t2, t3]
        var drag = TagDragReorderState(initial: persisted)

        let frames: [Int64: CGRect] = [
            1: CGRect(x: 0, y: 0, width: 60, height: 28),
            2: CGRect(x: 68, y: 0, width: 60, height: 28),
            3: CGRect(x: 136, y: 0, width: 60, height: 28),
        ]

        drag.startDrag(tagId: 1)
        // Small move does not cross neighbor center (midX = 98): 30 + 50 = 80 < 98.
        drag.handleDragMove(deltaX: 50, framesById: frames)
        XCTAssertEqual(drag.displayList.map(\.id), [1, 2, 3])

        // Crossing center (30 + 75 = 105 > 98) swaps 1 and 2.
        drag.handleDragMove(deltaX: 25, framesById: frames)
        XCTAssertEqual(drag.displayList.map(\.id), [2, 1, 3])

        let finalized = drag.finalizeDrag(persisted: persisted)
        XCTAssertEqual(finalized, [2, 1, 3])
        XCTAssertNil(drag.draggingTagId)

        // Cancelling a subsequent drag reverts to persisted order.
        drag.syncFromSource(persisted)
        drag.startDrag(tagId: 1)
        drag.handleDragMove(deltaX: 80, framesById: frames)
        XCTAssertEqual(drag.displayList.map(\.id), [2, 1, 3])
        drag.cancelDrag(persisted: persisted)
        XCTAssertEqual(drag.displayList.map(\.id), [1, 2, 3])
    }

    func testTagDragReorderStateUnequalWidthsDoesNotSkipUnreachedTag() {
        // Reproduces 20pt / 100pt / 20pt chips with 8pt spacing:
        // Chip 1: [0, 20], Chip 2: [28, 128] (midX = 78), Chip 3: [136, 156] (midX = 146).
        let t1 = PasteTagViewModel(id: 1, name: "A", color: 0xFF00_00FF, sortOrder: 1)
        let t2 = PasteTagViewModel(id: 2, name: "LongTagName", color: 0xFF00_FF00, sortOrder: 2)
        let t3 = PasteTagViewModel(id: 3, name: "C", color: 0xFFFF_0000, sortOrder: 3)
        var drag = TagDragReorderState(initial: [t1, t2, t3])

        let initialFrames: [Int64: CGRect] = [
            1: CGRect(x: 0, y: 0, width: 20, height: 28),
            2: CGRect(x: 28, y: 0, width: 100, height: 28),
            3: CGRect(x: 136, y: 0, width: 20, height: 28),
        ]

        drag.startDrag(tagId: 1)
        // Move right by 69pt -> center = 10 + 69 = 79 > 78 -> swaps to [2, 1, 3].
        drag.handleDragMove(deltaX: 69, framesById: initialFrames)
        XCTAssertEqual(drag.displayList.map(\.id), [2, 1, 3])

        // Post-swap layout: Chip 2: [0, 100], Chip 1: [108, 128] (midX = 118), Chip 3: [136, 156] (midX = 146).
        let postSwapFrames: [Int64: CGRect] = [
            2: CGRect(x: 0, y: 0, width: 100, height: 28),
            1: CGRect(x: 108, y: 0, width: 20, height: 28),
            3: CGRect(x: 136, y: 0, width: 20, height: 28),
        ]
        // Pointer center should still be at 79 (118 + (-39) = 79). Moving +1pt gives 80 << 146, must stay [2, 1, 3].
        drag.handleDragMove(deltaX: 1, framesById: postSwapFrames)
        XCTAssertEqual(drag.displayList.map(\.id), [2, 1, 3])
    }

    func testDefaultTagColorAndPillMetricsMatchKotlinPasteTag() {
        XCTAssertEqual(SearchWindowMetrics.defaultTagColors.count, 8)
        XCTAssertEqual(SearchWindowMetrics.defaultTagColor(forNextSortOrder: 0), 0xFFFF_9500)
        XCTAssertEqual(SearchWindowMetrics.defaultTagColor(forNextSortOrder: 3), 0xFF00_7AFF)
        XCTAssertEqual(SearchWindowMetrics.defaultTagColor(forNextSortOrder: 7), 0xFFFF_3B30)
        XCTAssertGreaterThan(
            SearchWindowMetrics.tagAddChipMinWidth,
            SearchWindowMetrics.tagChipHeight,
            "Add-tag button must remain pill-shaped (wider than tall) at the same height as tag chips"
        )
    }

    @MainActor
    func testInlineCreateTagPrefillsUnnamedColorAndCommitsOrCancels() async throws {
        let host = FakeAppHost()
        let existing = PasteTagViewModel(id: 1, name: "review", color: 0xFFFF_9500, sortOrder: 3)
        host.tagsValue = [existing]

        let created = LockedBox<[(String, Int64)]>([])
        host.createTagHandler = { name, color in
            created.withLock { $0.append((name, color)) }
            let next = PasteTagViewModel(id: 2, name: name, color: color, sortOrder: 4)
            host.tagsValue = [existing, next]
            return next
        }

        let store = HistoryStore(pageSize: 10)
        store.activateSubscription(host: host)
        try await Task.sleep(for: .milliseconds(40))

        // Keyboard activation on the trailing "+" pill starts inline creation.
        store.focusZone(.tagBar, tagBarAtEnd: true)
        XCTAssertEqual(store.highlightedTagIndex, 1)
        store.activateHighlightedTag()

        XCTAssertEqual(
            store.draftNewTag,
            DraftNewTag(
                name: SearchWindowMetrics.defaultNewTagName,
                color: SearchWindowMetrics.defaultTagColor(forNextSortOrder: 3),
                sortOrder: 4
            )
        )
        XCTAssertNil(store.editingTagId)
        XCTAssertTrue(store.isEditingTag)

        // Blank submit cancels without creating and returns focus to pasteList.
        store.commitNewTag(name: "   ")
        try await Task.sleep(for: .milliseconds(40))
        XCTAssertNil(store.draftNewTag)
        XCTAssertFalse(store.isEditingTag)
        XCTAssertEqual(store.focusedZone, .pasteList)
        XCTAssertTrue(created.withLock { $0.isEmpty })

        // Non-blank submit creates the tag with the drafted color and returns focus to pasteList.
        store.startCreatingTag()
        store.commitNewTag(name: "  Work  ")
        try await Task.sleep(for: .milliseconds(40))

        XCTAssertNil(store.draftNewTag)
        XCTAssertEqual(store.focusedZone, .pasteList)
        let recorded = created.withLock { $0 }
        XCTAssertEqual(recorded.count, 1)
        XCTAssertEqual(recorded[0].0, "Work")
        XCTAssertEqual(recorded[0].1, 0xFF00_7AFF)
        XCTAssertEqual(store.tags.map(\.name), ["review", "Work"])
    }

    @MainActor
    func testInlineRenameTagCommitsDeletesOnBlankAndResetsOnClose() async throws {
        let host = FakeAppHost()
        let tag = PasteTagViewModel(id: 7, name: "review", color: 0xFFFF_9500, sortOrder: 1)
        host.tagsValue = [tag]

        let store = HistoryStore(pageSize: 10)
        store.activateSubscription(host: host)
        try await Task.sleep(for: .milliseconds(40))

        // Starting rename clears any draft new tag.
        store.startCreatingTag()
        XCTAssertNotNil(store.draftNewTag)
        store.startEditingTag(7)
        XCTAssertNil(store.draftNewTag)
        XCTAssertEqual(store.editingTagId, 7)

        // Cancel leaves tag unchanged and restores pasteList focus.
        store.cancelTagEditing(restorePasteListFocus: true)
        XCTAssertNil(store.editingTagId)
        XCTAssertEqual(store.focusedZone, .pasteList)
        XCTAssertEqual(store.tags.first?.name, "review")

        // Non-blank rename updates tag and restores pasteList focus.
        store.startEditingTag(7)
        store.commitTagRename(tagId: 7, name: "  docs  ")
        try await Task.sleep(for: .milliseconds(40))
        XCTAssertNil(store.editingTagId)
        XCTAssertEqual(store.focusedZone, .pasteList)
        XCTAssertEqual(store.tags.first?.name, "docs")

        // Blank rename deletes tag (matching Kotlin SearchTagItem.onSubmitName).
        store.startEditingTag(7)
        store.commitTagRename(tagId: 7, name: "   ")
        try await Task.sleep(for: .milliseconds(40))
        XCTAssertNil(store.editingTagId)
        XCTAssertEqual(store.focusedZone, .pasteList)
        XCTAssertTrue(store.tags.isEmpty)

        // resetSearch and deactivateSubscription both clear active inline tag editing.
        store.startCreatingTag()
        XCTAssertTrue(store.isEditingTag)
        store.resetSearch()
        XCTAssertFalse(store.isEditingTag)

        store.startCreatingTag()
        XCTAssertTrue(store.isEditingTag)
        store.deactivateSubscription()
        XCTAssertFalse(store.isEditingTag)
    }

    @MainActor
    func testInlineRenameBlankFocusLossCancelsWithoutDeletingWhileEnterDeletes() async throws {
        func findTextFields(in view: NSView) -> [NSTextField] {
            var result: [NSTextField] = []
            if let field = view as? NSTextField {
                result.append(field)
            }
            for subview in view.subviews {
                result.append(contentsOf: findTextFields(in: subview))
            }
            return result
        }

        let host = FakeAppHost()
        let tag = PasteTagViewModel(id: 9, name: "review", color: 0xFFFF_9500, sortOrder: 1)
        host.tagsValue = [tag]

        let store = HistoryStore(pageSize: 10)
        store.activateSubscription(host: host)
        try await Task.sleep(for: .milliseconds(40))

        let panel = CrossPastePanel(
            contentRect: NSRect(x: 0, y: 0, width: 1200, height: SearchWindowMetrics.defaultHeight)
        )
        let hosting = NSHostingView(
            rootView: HistoryPanelView(
                store: store,
                focusToken: 1,
                onSelectPaste: { _, _ in },
                onClose: {}
            )
        )
        hosting.frame = NSRect(origin: .zero, size: panel.frame.size)
        panel.contentView = hosting
        panel.orderFrontRegardless()
        panel.makeKey()
        defer { panel.orderOut(nil) }

        // 1. Start inline rename, clear text, then lose focus -> must cancel and keep tag intact.
        store.startEditingTag(9)
        try await Task.sleep(for: .milliseconds(80))
        hosting.layoutSubtreeIfNeeded()

        let inlineField1 = try XCTUnwrap(
            findTextFields(in: hosting).first(where: { $0.stringValue == "review" })
        )
        if inlineField1.currentEditor() == nil {
            panel.makeFirstResponder(inlineField1)
        }
        let editor1 = try XCTUnwrap(inlineField1.currentEditor() as? NSTextView)
        editor1.string = "   "
        editor1.didChangeText()
        panel.makeFirstResponder(nil)
        try await Task.sleep(for: .milliseconds(80))

        XCTAssertNil(store.editingTagId)
        XCTAssertEqual(store.tags.map(\.id), [9], "Blank focus loss must not delete an existing tag")
        XCTAssertEqual(store.tags.first?.name, "review")

        // 2. Start inline rename again, clear text, then submit via Enter -> deletes tag.
        store.startEditingTag(9)
        try await Task.sleep(for: .milliseconds(80))
        hosting.layoutSubtreeIfNeeded()

        let inlineField2 = try XCTUnwrap(
            findTextFields(in: hosting).first(where: { $0.stringValue == "review" })
        )
        if inlineField2.currentEditor() == nil {
            panel.makeFirstResponder(inlineField2)
        }
        let editor2 = try XCTUnwrap(inlineField2.currentEditor() as? NSTextView)
        editor2.string = "   "
        editor2.didChangeText()
        let returnEvent = try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown,
                location: .zero,
                modifierFlags: [],
                timestamp: 0,
                windowNumber: panel.windowNumber,
                context: nil,
                characters: "\r",
                charactersIgnoringModifiers: "\r",
                isARepeat: false,
                keyCode: 36
            )
        )
        editor2.keyDown(with: returnEvent)
        try await Task.sleep(for: .milliseconds(80))

        XCTAssertNil(store.editingTagId)
        XCTAssertTrue(store.tags.isEmpty, "Explicit Enter on blank rename should delete the tag")
    }

    @MainActor
    func testUpdateTagColorUpdatesTagSwatchInStore() async throws {
        let host = FakeAppHost()
        let tag = PasteTagViewModel(id: 5, name: "review", color: 0xFFFF_9500, sortOrder: 1)
        host.tagsValue = [tag]

        let store = HistoryStore(pageSize: 10)
        store.activateSubscription(host: host)
        try await Task.sleep(for: .milliseconds(40))

        XCTAssertEqual(store.tags.first?.color, 0xFFFF_9500)
        store.updateTagColor(tagId: 5, color: 0xFF00_7AFF)
        try await Task.sleep(for: .milliseconds(40))

        XCTAssertEqual(store.tags.first?.color, 0xFF00_7AFF)
    }

    @MainActor
    func testTagChipInteractionSingleClickDoubleClickLongPressDragAndContextMenu() async throws {
        let panel = CrossPastePanel(contentRect: NSRect(x: 0, y: 0, width: 240, height: 80))
        let view = TagChipInteractionNSView(frame: NSRect(x: 20, y: 20, width: 100, height: 32))
        view.minimumPressDuration = 0.06
        view.selectedColor = 0xFFFF_9500
        view.renameTitle = "Rename"
        view.deleteTitle = "Delete"
        panel.contentView?.addSubview(view)
        panel.orderFrontRegardless()
        defer { panel.orderOut(nil) }

        var tapCount = 0
        var doubleTapCount = 0
        var dragStarts: [CGFloat] = []
        var dragDeltas: [CGFloat] = []
        var dragEndCount = 0

        view.onTap = { tapCount += 1 }
        view.onDoubleTap = { doubleTapCount += 1 }
        view.onDragChanged = { delta, isStart in
            if isStart {
                dragStarts.append(delta)
            } else {
                dragDeltas.append(delta)
            }
        }
        view.onDragEnded = { dragEndCount += 1 }

        func sendMouseEvent(
            _ type: NSEvent.EventType,
            at location: NSPoint,
            clickCount: Int = 1,
            modifierFlags: NSEvent.ModifierFlags = [],
            timestamp: TimeInterval
        ) throws {
            let event = try XCTUnwrap(
                NSEvent.mouseEvent(
                    with: type,
                    location: location,
                    modifierFlags: modifierFlags,
                    timestamp: timestamp,
                    windowNumber: panel.windowNumber,
                    context: nil,
                    eventNumber: 0,
                    clickCount: clickCount,
                    pressure: 1
                )
            )
            panel.sendEvent(event)
        }

        func wait(for seconds: TimeInterval) async throws {
            try await Task.sleep(nanoseconds: UInt64(seconds * 1_000_000_000))
        }

        let inside = NSPoint(x: 60, y: 36)
        let outside = NSPoint(x: 200, y: 36)
        let waitAfterClick = NSEvent.doubleClickInterval + 0.1

        // 1) Single click triggers onTap once after AppKit's native double-click interval.
        var t = ProcessInfo.processInfo.systemUptime
        try sendMouseEvent(.leftMouseDown, at: inside, clickCount: 1, timestamp: t)
        try sendMouseEvent(.leftMouseUp, at: inside, clickCount: 1, timestamp: t + 0.01)
        try await wait(for: waitAfterClick)
        XCTAssertEqual(tapCount, 1)
        XCTAssertEqual(doubleTapCount, 0)

        // 2) Double click triggers onDoubleTap without firing onTap.
        t = ProcessInfo.processInfo.systemUptime
        try sendMouseEvent(.leftMouseDown, at: inside, clickCount: 1, timestamp: t)
        try sendMouseEvent(.leftMouseUp, at: inside, clickCount: 1, timestamp: t + 0.01)
        try sendMouseEvent(.leftMouseDown, at: inside, clickCount: 2, timestamp: t + 0.04)
        try sendMouseEvent(.leftMouseUp, at: inside, clickCount: 2, timestamp: t + 0.05)
        try await wait(for: waitAfterClick)
        XCTAssertEqual(tapCount, 1)
        XCTAssertEqual(doubleTapCount, 1)

        // 3) Long press (>= minimumPressDuration) with movement during the wait applies the
        // accumulated drift immediately on `.began` and reports only the incremental delta next.
        t = ProcessInfo.processInfo.systemUptime
        try sendMouseEvent(.leftMouseDown, at: inside, clickCount: 1, timestamp: t)
        try sendMouseEvent(.leftMouseDragged, at: NSPoint(x: 135, y: 36), clickCount: 1, timestamp: t + 0.02)
        try await wait(for: 0.1)
        XCTAssertEqual(dragStarts.count, 1)
        XCTAssertEqual(dragStarts[0], 75, accuracy: 0.5)
        XCTAssertTrue(dragDeltas.isEmpty)
        try sendMouseEvent(.leftMouseDragged, at: NSPoint(x: 136, y: 36), clickCount: 1, timestamp: t + 0.12)
        try sendMouseEvent(.leftMouseUp, at: NSPoint(x: 136, y: 36), clickCount: 1, timestamp: t + 0.13)
        try await wait(for: waitAfterClick)
        XCTAssertEqual(dragDeltas.count, 1)
        XCTAssertEqual(dragDeltas[0], 1, accuracy: 0.5)
        XCTAssertEqual(dragEndCount, 1)
        XCTAssertEqual(tapCount, 1)
        XCTAssertEqual(doubleTapCount, 1)

        // 4) Single click followed immediately (within double-click interval) by a long-press drag
        // starts drag reorder and must NOT misfire double-click rename.
        t = ProcessInfo.processInfo.systemUptime
        try sendMouseEvent(.leftMouseDown, at: inside, clickCount: 1, timestamp: t)
        try sendMouseEvent(.leftMouseUp, at: inside, clickCount: 1, timestamp: t + 0.01)
        try await wait(for: 0.04)
        try sendMouseEvent(.leftMouseDown, at: inside, clickCount: 2, timestamp: t + 0.05)
        try await wait(for: 0.1)
        try sendMouseEvent(.leftMouseDragged, at: NSPoint(x: 84, y: 36), clickCount: 2, timestamp: t + 0.16)
        try sendMouseEvent(.leftMouseUp, at: NSPoint(x: 84, y: 36), clickCount: 2, timestamp: t + 0.17)
        try await wait(for: waitAfterClick)
        XCTAssertEqual(dragStarts.count, 2)
        XCTAssertEqual(dragEndCount, 2)
        XCTAssertEqual(doubleTapCount, 1)

        // 5) Press inside and release outside does not trigger tap or double-tap.
        let tapsBeforeOutside = tapCount
        t = ProcessInfo.processInfo.systemUptime
        try sendMouseEvent(.leftMouseDown, at: inside, clickCount: 1, timestamp: t)
        try sendMouseEvent(.leftMouseUp, at: outside, clickCount: 1, timestamp: t + 0.01)
        try await wait(for: waitAfterClick)
        XCTAssertEqual(tapCount, tapsBeforeOutside)
        XCTAssertEqual(doubleTapCount, 1)

        // 6) Right-click context menu contains Rename, color palette view, separator, and Delete.
        let rightDown = try XCTUnwrap(
            NSEvent.mouseEvent(
                with: .rightMouseDown,
                location: inside,
                modifierFlags: [],
                timestamp: ProcessInfo.processInfo.systemUptime,
                windowNumber: panel.windowNumber,
                context: nil,
                eventNumber: 0,
                clickCount: 1,
                pressure: 1
            )
        )
        let menu = try XCTUnwrap(view.menu(for: rightDown))
        XCTAssertEqual(menu.items.count, 4)
        XCTAssertEqual(menu.items[0].title, "Rename")
        XCTAssertNotNil(menu.items[1].view)
        XCTAssertTrue(menu.items[2].isSeparatorItem)
        XCTAssertEqual(menu.items[3].title, "Delete")
    }

    @MainActor
    func testHistoryPanelTagChipClickFiltersHistoryByTag() async throws {
        func findTagInteractionViews(in view: NSView) -> [TagChipInteractionNSView] {
            var found: [TagChipInteractionNSView] = []
            if let tagView = view as? TagChipInteractionNSView {
                found.append(tagView)
            }
            for subview in view.subviews {
                found.append(contentsOf: findTagInteractionViews(in: subview))
            }
            return found
        }

        let host = FakeAppHost()
        let tag = PasteTagViewModel(id: 7, name: "Work", color: 0xFFFF_9500, sortOrder: 1)
        host.tagsValue = [tag]
        let store = HistoryStore()
        store.activateSubscription(host: host)
        defer { store.deactivateSubscription() }

        for _ in 0..<40 {
            if store.tags.count == 1, host.activeSubscriptionHandle != nil { break }
            try await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(store.tags, [tag])

        let panel = CrossPastePanel(contentRect: NSRect(x: 0, y: 0, width: 1200, height: 332))
        let hostingView = NSHostingView(
            rootView: HistoryPanelView(
                store: store,
                focusToken: 1,
                onSelectPaste: { _, _ in },
                onClose: {}
            )
        )
        hostingView.frame = NSRect(x: 0, y: 0, width: 1200, height: 332)
        panel.installHostedView(hostingView)
        panel.orderFrontRegardless()
        defer { panel.orderOut(nil) }
        panel.layoutIfNeeded()
        hostingView.layoutSubtreeIfNeeded()

        var tagViews = findTagInteractionViews(in: hostingView)
        for _ in 0..<20 where tagViews.isEmpty {
            try await Task.sleep(nanoseconds: 25_000_000)
            hostingView.layoutSubtreeIfNeeded()
            tagViews = findTagInteractionViews(in: hostingView)
        }
        let chipView = try XCTUnwrap(tagViews.first)

        let centerInWindow = chipView.convert(
            NSPoint(x: chipView.bounds.midX, y: chipView.bounds.midY),
            to: nil
        )
        let now = ProcessInfo.processInfo.systemUptime
        let down = try XCTUnwrap(
            NSEvent.mouseEvent(
                with: .leftMouseDown,
                location: centerInWindow,
                modifierFlags: [],
                timestamp: now,
                windowNumber: panel.windowNumber,
                context: nil,
                eventNumber: 0,
                clickCount: 1,
                pressure: 1
            )
        )
        let up = try XCTUnwrap(
            NSEvent.mouseEvent(
                with: .leftMouseUp,
                location: centerInWindow,
                modifierFlags: [],
                timestamp: now + 0.01,
                windowNumber: panel.windowNumber,
                context: nil,
                eventNumber: 0,
                clickCount: 1,
                pressure: 1
            )
        )

        panel.sendEvent(down)
        panel.sendEvent(up)
        try await Task.sleep(nanoseconds: UInt64((NSEvent.doubleClickInterval + 0.1) * 1_000_000_000))

        for _ in 0..<40 {
            if store.selectedTagId == 7, host.activeSubscriptionHandle?.queries.last?.tagId == 7 { break }
            try await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(store.selectedTagId, 7)
        XCTAssertEqual(host.activeSubscriptionHandle?.queries.last?.tagId, 7)
    }

    @MainActor
    func testPasteCardContextMenuTagSubmenuRendersColoredNonTemplateDots() throws {
        let orangeColor: Int64 = 0xFFFF_9500
        let blueColor: Int64 = 0xFF00_7AFF
        let dot = PasteCardRowView.tagMenuDotImage(forTagColor: orangeColor)
        XCTAssertFalse(dot.isTemplate)
        XCTAssertEqual(dot.size, NSSize(width: 14, height: 14))

        func centerRGB(of image: NSImage) throws -> (r: CGFloat, g: CGFloat, b: CGFloat, a: CGFloat) {
            let cgImage = try XCTUnwrap(image.cgImage(forProposedRect: nil, context: nil, hints: nil))
            let width = cgImage.width
            let height = cgImage.height
            var pixels = [UInt8](repeating: 0, count: width * height * 4)
            let srgb = try XCTUnwrap(CGColorSpace(name: CGColorSpace.sRGB))
            let ctx = try XCTUnwrap(
                CGContext(
                    data: &pixels,
                    width: width,
                    height: height,
                    bitsPerComponent: 8,
                    bytesPerRow: width * 4,
                    space: srgb,
                    bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
                )
            )
            ctx.draw(cgImage, in: CGRect(x: 0, y: 0, width: width, height: height))
            let offset = ((height / 2) * width + (width / 2)) * 4
            return (
                CGFloat(pixels[offset]) / 255.0,
                CGFloat(pixels[offset + 1]) / 255.0,
                CGFloat(pixels[offset + 2]) / 255.0,
                CGFloat(pixels[offset + 3]) / 255.0
            )
        }

        let dotRGB = try centerRGB(of: dot)
        XCTAssertEqual(dotRGB.r, 1.0, accuracy: 0.02)
        XCTAssertEqual(dotRGB.g, 0x95 / 255.0, accuracy: 0.02)
        XCTAssertEqual(dotRGB.b, 0.0, accuracy: 0.02)
        XCTAssertEqual(dotRGB.a, 1.0, accuracy: 0.02)

        let card = makeTestCard(id: 42, preview: "Hello")
        let tags = [
            PasteTagViewModel(id: 1, name: "OrangeTag", color: orangeColor, sortOrder: 1),
            PasteTagViewModel(id: 2, name: "BlueTag", color: blueColor, sortOrder: 2),
        ]
        let localeStore = LocaleStore()
        let metrics = SearchWindowMetrics(searchWindowHeight: SearchWindowMetrics.defaultHeight)

        let hostingView = NSHostingView(
            rootView: PasteCardRowView(
                card: card,
                index: 0,
                metrics: metrics,
                isSelected: true,
                showTop9: false,
                relativeTime: "Just now",
                tags: tags,
                pasteTagsState: .loaded([1]),
                localeStore: localeStore,
                onSelect: {},
                onDoubleTap: {},
                onCopy: {},
                onPaste: { _ in },
                onOpenDetail: {},
                onToggleTag: { _ in },
                onDelete: {}
            )
        )
        let frame = NSRect(x: 0, y: 0, width: metrics.cardSize, height: metrics.cardSize)
        hostingView.frame = frame
        let window = NSWindow(contentRect: frame, styleMask: [.borderless], backing: .buffered, defer: false)
        window.contentView = hostingView
        window.layoutIfNeeded()
        hostingView.layoutSubtreeIfNeeded()

        let center = NSPoint(x: frame.midX, y: frame.midY)
        let rightDown = try XCTUnwrap(
            NSEvent.mouseEvent(
                with: .rightMouseDown,
                location: center,
                modifierFlags: [],
                timestamp: 0,
                windowNumber: window.windowNumber,
                context: nil,
                eventNumber: 0,
                clickCount: 1,
                pressure: 1
            )
        )
        let hitView = try XCTUnwrap(hostingView.hitTest(center))
        var cursor: NSView? = hitView
        var resolvedMenu: NSMenu?
        while let current = cursor {
            if let menu = current.menu(for: rightDown) {
                resolvedMenu = menu
                break
            }
            cursor = current.superview
        }
        let contextMenu = try XCTUnwrap(resolvedMenu)
        let tagsMenuItem = try XCTUnwrap(
            contextMenu.items.first { $0.title == localeStore.t("tags") && $0.submenu != nil }
        )
        let submenu = try XCTUnwrap(tagsMenuItem.submenu)
        submenu.delegate?.menuNeedsUpdate?(submenu)

        XCTAssertEqual(submenu.items.count, 2)
        let orangeItem = submenu.items[0]
        XCTAssertEqual(orangeItem.title, "OrangeTag")
        XCTAssertEqual(orangeItem.state, .on)
        let orangeImage = try XCTUnwrap(orangeItem.image)
        XCTAssertFalse(orangeImage.isTemplate)
        let orangeRGB = try centerRGB(of: orangeImage)
        XCTAssertEqual(orangeRGB.r, 1.0, accuracy: 0.03)
        XCTAssertEqual(orangeRGB.g, 0x95 / 255.0, accuracy: 0.03)
        XCTAssertEqual(orangeRGB.b, 0.0, accuracy: 0.03)

        let blueItem = submenu.items[1]
        XCTAssertEqual(blueItem.title, "BlueTag")
        XCTAssertEqual(blueItem.state, .off)
        let blueImage = try XCTUnwrap(blueItem.image)
        XCTAssertFalse(blueImage.isTemplate)
        let blueRGB = try centerRGB(of: blueImage)
        XCTAssertEqual(blueRGB.r, 0.0, accuracy: 0.03)
        XCTAssertEqual(blueRGB.g, 0x7A / 255.0, accuracy: 0.03)
        XCTAssertEqual(blueRGB.b, 1.0, accuracy: 0.03)
    }
}
