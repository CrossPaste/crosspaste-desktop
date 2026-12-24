import AppKit
import CrossPasteFFI
import SwiftUI
import XCTest
@testable import CrossPasteCore

final class MultiSelectGuideAndTutorialTests: XCTestCase {
    private func makeCard(id: Int64, createdAtMs: Int64 = 1_700_000_000_000) -> PasteCardViewModel {
        PasteCardViewModel(
            id: id,
            createdAtMs: createdAtMs,
            kind: .text,
            preview: "Item \(id)",
            title: nil,
            sourceApp: "Notes",
            sourceIconPath: nil,
            thumbnailPath: nil,
            colorArgb: nil,
            fileCount: nil,
            charCount: 6,
            urlTitle: nil,
            urlRaw: nil,
            primaryFileName: nil,
            primaryFilePath: nil,
            externalFolderName: nil,
            isRefFiles: false,
            imageWidth: nil,
            imageHeight: nil,
            richBackgroundArgb: nil,
            richPreviewHtml: nil,
            richPreviewRtf: nil,
            sizeBytes: 6,
            favorite: false,
            isRemote: false,
            isLoading: false
        )
    }

    @MainActor
    private func applyTestSnapshot(_ store: HistoryStore, items: [PasteCardViewModel], revision: UInt64 = 1) {
        if store.currentGeneration == 0 {
            store.submitCurrentQuery()
        }
        store.applySnapshot(
            HistorySnapshot(
                revision: revision,
                queryGeneration: store.currentGeneration,
                items: items,
                nextCursor: nil,
                hasMore: false
            )
        )
    }

    // MARK: - Shift+Click Ordered Multi-Selection (Kotlin PasteSelectionViewModelTest parity)

    @MainActor
    func testShiftClickTogglesOrderedMultiSelectionAndKeepsAtLeastOne() {
        let store = HistoryStore()
        let cards = (1...5).map { makeCard(id: Int64($0), createdAtMs: Int64(1000 - $0)) }
        applyTestSnapshot(store, items: cards)

        // Initial selection is row 0.
        XCTAssertEqual(store.selectedIndices, [0])
        XCTAssertEqual(store.selectedPasteIds, [1])
        XCTAssertTrue(store.isCardSelected(1))

        // Plain click replaces selection.
        store.select(pasteId: 2, isShiftPressed: false)
        XCTAssertEqual(store.selectedIndices, [1])
        XCTAssertEqual(store.selectedPasteIds, [2])

        // Shift+click appends in click order (not sorted by index).
        store.select(pasteId: 4, isShiftPressed: true)
        store.select(pasteId: 1, isShiftPressed: true)
        XCTAssertEqual(store.selectedIndices, [1, 3, 0])
        XCTAssertEqual(store.selectedCards.map(\.id), [2, 4, 1])
        XCTAssertTrue(store.isCardSelected(2))
        XCTAssertTrue(store.isCardSelected(4))
        XCTAssertTrue(store.isCardSelected(1))
        XCTAssertFalse(store.isCardSelected(3))

        // Shift+click on already-selected item removes it while preserving order.
        store.select(pasteId: 2, isShiftPressed: true)
        XCTAssertEqual(store.selectedIndices, [3, 0])
        XCTAssertEqual(store.selectedCards.map(\.id), [4, 1])

        // Remove down to one item, then Shift+click on the last item keeps it selected.
        store.select(pasteId: 1, isShiftPressed: true)
        XCTAssertEqual(store.selectedPasteIds, [4])
        store.select(pasteId: 4, isShiftPressed: true)
        XCTAssertEqual(store.selectedPasteIds, [4])

        // Plain click collapses back to single item.
        store.select(pasteId: 5, isShiftPressed: false)
        XCTAssertEqual(store.selectedPasteIds, [5])
    }

    @MainActor
    func testMoveSelectionWithMultiSelectionStepsFromMinAndMax() {
        let store = HistoryStore()
        let cards = (0..<5).map { makeCard(id: Int64($0 + 10), createdAtMs: Int64(2000 - $0)) }
        applyTestSnapshot(store, items: cards)

        // Select indices [2, 4] -> moveSelection(-1) uses min (2) - 1 = 1 and collapses.
        store.select(pasteId: 12, isShiftPressed: false)
        store.select(pasteId: 14, isShiftPressed: true)
        XCTAssertEqual(store.selectedIndices, [2, 4])

        store.moveSelection(delta: -1)
        XCTAssertEqual(store.selectedIndices, [1])
        XCTAssertEqual(store.selectedPasteIds, [11])

        // Select indices [1, 3] -> moveSelection(+1) uses max (3) + 1 = 4 and collapses.
        store.select(pasteId: 13, isShiftPressed: true)
        XCTAssertEqual(store.selectedIndices, [1, 3])

        store.moveSelection(delta: 1)
        XCTAssertEqual(store.selectedIndices, [4])
        XCTAssertEqual(store.selectedPasteIds, [14])
    }

    @MainActor
    func testMultiSelectionFollowsIdsWhenNewPastePrependsAndFallsBackOnRemoval() {
        let store = HistoryStore()
        let initial = [
            makeCard(id: 1, createdAtMs: 300),
            makeCard(id: 2, createdAtMs: 200),
            makeCard(id: 3, createdAtMs: 100),
        ]
        applyTestSnapshot(store, items: initial, revision: 1)

        store.select(pasteId: 1, isShiftPressed: false)
        store.select(pasteId: 3, isShiftPressed: true)
        XCTAssertEqual(store.selectedIndices, [0, 2])

        // New paste arrives on top -> indices shift to [1, 3] while IDs remain [1, 3].
        let prepended = [makeCard(id: 100, createdAtMs: 400)] + initial
        applyTestSnapshot(store, items: prepended, revision: 2)
        XCTAssertEqual(store.selectedPasteIds, [1, 3])
        XCTAssertEqual(store.selectedIndices, [1, 3])

        // Remove one selected item (id 1) -> keeps [3].
        applyTestSnapshot(store, items: [prepended[0], prepended[2], prepended[3]], revision: 3)
        XCTAssertEqual(store.selectedPasteIds, [3])

        // Remove last selected item (id 3, at index 2) -> selects adjacent surviving item (id 2, now at index 1)
        // instead of jumping selection back to index 0 (id 100).
        applyTestSnapshot(store, items: [prepended[0], prepended[2]], revision: 4)
        XCTAssertEqual(store.selectedPasteIds, [2])

        // Clearing selection after paste resets to first row.
        store.select(pasteId: 100, isShiftPressed: true)
        XCTAssertEqual(store.selectedPasteIds, [2, 100])
        store.clearSelectionAfterPaste()
        XCTAssertEqual(store.selectedPasteIds, [100])
    }

    @MainActor
    func testDeletingSelectedCardKeepsAdjacentSelectionAndDoesNotRequestScrollToStart() {
        let store = HistoryStore()
        let cards = (1...10).map { makeCard(id: Int64($0), createdAtMs: Int64(10_000 - $0 * 100)) }
        applyTestSnapshot(store, items: cards, revision: 1)

        // Select card at index 6 (id 7).
        store.select(pasteId: 7, isShiftPressed: false)
        let scrollReqBeforeDelete = store.scrollToSelectionRequest
        let topTokenBeforeDelete = store.scrollToTopToken
        let removalRevBeforeDelete = store.itemRemovalRevision

        // Delete id 7 (index 6) -> id 8 shifts into index 6 and becomes selected;
        // no scroll-to-top or selection-scroll jump is requested, and removal animation triggers.
        let afterDeleteMiddle = cards.filter { $0.id != 7 }
        applyTestSnapshot(store, items: afterDeleteMiddle, revision: 2)
        XCTAssertEqual(store.selectedPasteIds, [8])
        XCTAssertEqual(store.selectedPasteId, 8)
        XCTAssertEqual(store.scrollToSelectionRequest, scrollReqBeforeDelete)
        XCTAssertEqual(store.scrollToTopToken, topTokenBeforeDelete)
        XCTAssertEqual(store.itemRemovalRevision, removalRevBeforeDelete + 1)

        // Delete the very last card (id 10) while selected -> moves to new last card (id 9).
        store.select(pasteId: 10, isShiftPressed: false)
        let scrollReqBeforeLastDelete = store.scrollToSelectionRequest
        let afterDeleteLast = afterDeleteMiddle.filter { $0.id != 10 }
        applyTestSnapshot(store, items: afterDeleteLast, revision: 3)
        XCTAssertEqual(store.selectedPasteIds, [9])
        XCTAssertEqual(store.scrollToSelectionRequest, scrollReqBeforeLastDelete)
        XCTAssertEqual(store.scrollToTopToken, topTokenBeforeDelete)
        XCTAssertEqual(store.itemRemovalRevision, removalRevBeforeDelete + 2)

        // Prepending a new item at index 0 is NOT an in-place removal and preserves selection by ID.
        let withPrepended = [makeCard(id: 99, createdAtMs: 20_000)] + afterDeleteLast
        applyTestSnapshot(store, items: withPrepended, revision: 4)
        XCTAssertEqual(store.selectedPasteIds, [9])
        XCTAssertEqual(store.itemRemovalRevision, removalRevBeforeDelete + 2)

        // Submitting a brand-new search query DOES reset selection to index 0 and scrolls to start.
        store.updateSearchText("Item")
        applyTestSnapshot(store, items: withPrepended, revision: 1)
        XCTAssertEqual(store.selectedPasteIds, [99])
        XCTAssertEqual(store.scrollToTopToken, topTokenBeforeDelete + 1)
        XCTAssertEqual(store.itemRemovalRevision, removalRevBeforeDelete + 2)
    }

    @MainActor
    func testDeletingCardInScrolledHistoryPanelPreservesHorizontalScrollOffset() async throws {
        let store = HistoryStore()
        let cards = (1...20).map { makeCard(id: Int64($0), createdAtMs: Int64(20_000 - $0 * 100)) }
        applyTestSnapshot(store, items: cards, revision: 1)

        let view = HistoryPanelView(
            store: store,
            focusToken: 1,
            onSelectPaste: { _, _ in },
            onClose: {}
        )
        let hosting = NSHostingView(rootView: view)
        let frame = NSRect(x: 0, y: 0, width: 1000, height: SearchWindowMetrics.defaultHeight)
        hosting.frame = frame

        let window = NSWindow(
            contentRect: frame,
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        window.contentView = hosting
        window.makeKeyAndOrderFront(nil)
        defer { window.orderOut(nil) }

        func findHorizontalCardScrollView(in root: NSView) -> NSScrollView? {
            if let sv = root as? NSScrollView,
               let doc = sv.documentView,
               doc.bounds.width > sv.contentView.bounds.width + 500
            {
                return sv
            }
            for sub in root.subviews {
                if let found = findHorizontalCardScrollView(in: sub) {
                    return found
                }
            }
            return nil
        }

        // Wait for SwiftUI layout to realize the horizontal NSScrollView.
        var cardScrollView: NSScrollView?
        for _ in 0..<40 {
            hosting.layoutSubtreeIfNeeded()
            if let found = findHorizontalCardScrollView(in: hosting) {
                cardScrollView = found
                break
            }
            try await Task.sleep(for: .milliseconds(25))
        }
        let scrollView = try XCTUnwrap(cardScrollView, "Expected horizontal card strip NSScrollView")

        // Scroll right to x = 1400 (cards ~5..9 visible) and select card 8 (index 7).
        let targetOffset: CGFloat = 1400
        scrollView.contentView.scroll(to: NSPoint(x: targetOffset, y: 0))
        scrollView.reflectScrolledClipView(scrollView.contentView)
        try await Task.sleep(for: .milliseconds(50))
        XCTAssertEqual(scrollView.contentView.bounds.origin.x, targetOffset, accuracy: 2.0)

        store.select(pasteId: 8, isShiftPressed: false)
        try await Task.sleep(for: .milliseconds(100))
        let offsetBeforeDelete = scrollView.contentView.bounds.origin.x
        XCTAssertGreaterThan(offsetBeforeDelete, 1000, "Scroll offset should remain scrolled right before deletion")

        // Delete the selected card (id 8) and wait past the removal animation duration.
        let afterDelete = cards.filter { $0.id != 8 }
        applyTestSnapshot(store, items: afterDelete, revision: 2)
        try await Task.sleep(for: .milliseconds(350))

        let offsetAfterDelete = scrollView.contentView.bounds.origin.x
        XCTAssertEqual(
            offsetAfterDelete,
            offsetBeforeDelete,
            accuracy: 5.0,
            "Deleting a card while scrolled right must NOT jump back to the start"
        )
        XCTAssertEqual(store.selectedPasteId, 9)
    }

    @MainActor
    func testCardInteractionNSViewShiftDoubleClickDoesNotTriggerDoubleTap() {
        let view = CardInteractionNSView(frame: NSRect(x: 0, y: 0, width: 200, height: 200))
        var selectEvents: [Bool] = []
        var doubleTapCount = 0
        view.onSelectWithShift = { shift in selectEvents.append(shift) }
        view.onDoubleTap = { doubleTapCount += 1 }

        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 200, height: 200),
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        window.contentView = view

        func makeEvent(
            _ type: NSEvent.EventType,
            clickCount: Int,
            timestamp: TimeInterval,
            modifiers: NSEvent.ModifierFlags
        ) -> NSEvent {
            NSEvent.mouseEvent(
                with: type,
                location: NSPoint(x: 100, y: 100),
                modifierFlags: modifiers,
                timestamp: timestamp,
                windowNumber: window.windowNumber,
                context: nil,
                eventNumber: 1,
                clickCount: clickCount,
                pressure: type == .leftMouseDown ? 1.0 : 0.0
            )!
        }

        // Shift+click twice rapidly within doubleClickInterval -> toggles selection twice, never double-taps.
        view.mouseDown(with: makeEvent(.leftMouseDown, clickCount: 1, timestamp: 10.0, modifiers: [.shift]))
        view.mouseUp(with: makeEvent(.leftMouseUp, clickCount: 1, timestamp: 10.02, modifiers: [.shift]))
        view.mouseDown(with: makeEvent(.leftMouseDown, clickCount: 2, timestamp: 10.10, modifiers: [.shift]))
        view.mouseUp(with: makeEvent(.leftMouseUp, clickCount: 2, timestamp: 10.12, modifiers: [.shift]))

        XCTAssertEqual(selectEvents, [true, true])
        XCTAssertEqual(doubleTapCount, 0, "Shift+double-click must never trigger quick-paste double-tap")

        // Regular double-click without Shift triggers double-tap once.
        view.mouseDown(with: makeEvent(.leftMouseDown, clickCount: 1, timestamp: 20.0, modifiers: []))
        view.mouseUp(with: makeEvent(.leftMouseUp, clickCount: 1, timestamp: 20.02, modifiers: []))
        view.mouseDown(with: makeEvent(.leftMouseDown, clickCount: 2, timestamp: 20.10, modifiers: []))
        view.mouseUp(with: makeEvent(.leftMouseUp, clickCount: 2, timestamp: 20.12, modifiers: []))

        XCTAssertEqual(selectEvents, [true, true, false, false])
        XCTAssertEqual(doubleTapCount, 1)
    }

    // MARK: - Sequential Multi-Paste (PasteActionController)

    @MainActor
    func testPerformSequentialPasteDispatchesItemsInSelectionOrder() {
        let host = SequentialPasteProbeHost()
        let dispatcher = RecordingPasteKeystrokeDispatcher()
        let controller = PasteActionController(
            permissionChecker: StaticAccessibilityChecker(trusted: true),
            keystrokeDispatcher: dispatcher,
            focusRestoreDelay: .milliseconds(5),
            focusPollInterval: .milliseconds(5),
            focusRestoreTimeout: .milliseconds(50),
            sequentialPasteInterval: .milliseconds(15)
        )

        let exp = expectation(description: "sequential paste finishes")
        var finalResult: PasteDispatchResult?
        var hideCount = 0

        let started = controller.performSequentialPaste(
            pasteIds: [10, 30, 20],
            mode: .default,
            host: host,
            onBeforeFocusRestore: { hideCount += 1 },
            restoreFocus: { true },
            isTargetFrontmost: { true },
            onComplete: { result in
                finalResult = result
                exp.fulfill()
            }
        )

        XCTAssertTrue(started)
        wait(for: [exp], timeout: 3.0)

        XCTAssertFalse(controller.isPasteInFlight)
        XCTAssertEqual(hideCount, 1)
        XCTAssertEqual(host.pastedIds, [10, 30, 20])
        XCTAssertEqual(dispatcher.commandVCount, 3)
        XCTAssertEqual(finalResult, .pastedAutomatically(pasteId: 20))
    }

    @MainActor
    func testPerformSequentialPasteStopsAfterFirstItemWhenAccessibilityDenied() {
        let host = SequentialPasteProbeHost()
        let dispatcher = RecordingPasteKeystrokeDispatcher()
        let controller = PasteActionController(
            permissionChecker: StaticAccessibilityChecker(trusted: false),
            keystrokeDispatcher: dispatcher,
            focusRestoreDelay: .milliseconds(5),
            focusPollInterval: .milliseconds(5),
            focusRestoreTimeout: .milliseconds(50),
            sequentialPasteInterval: .milliseconds(10)
        )

        let exp = expectation(description: "manual paste fallback")
        var finalResult: PasteDispatchResult?

        controller.performSequentialPaste(
            pasteIds: [10, 20, 30],
            mode: .default,
            host: host,
            onBeforeFocusRestore: {},
            restoreFocus: { true },
            isTargetFrontmost: { true },
            onComplete: { result in
                finalResult = result
                exp.fulfill()
            }
        )

        wait(for: [exp], timeout: 2.0)

        XCTAssertEqual(host.pastedIds, [10])
        XCTAssertEqual(dispatcher.commandVCount, 0)
        XCTAssertEqual(finalResult, .copiedManualPasteRequired(pasteId: 10))
    }

    @MainActor
    func testPerformSequentialPasteStopsSafelyWhenTargetLosesFocusMidSequence() {
        let host = SequentialPasteProbeHost()
        let dispatcher = RecordingPasteKeystrokeDispatcher()
        let controller = PasteActionController(
            permissionChecker: StaticAccessibilityChecker(trusted: true),
            keystrokeDispatcher: dispatcher,
            focusRestoreDelay: .milliseconds(5),
            focusPollInterval: .milliseconds(5),
            focusRestoreTimeout: .milliseconds(50),
            sequentialPasteInterval: .milliseconds(15)
        )

        var targetStillFrontmost = true
        dispatcher.onSendCommandV = { count in
            // After pasting the first item, simulate the user switching to another app.
            if count == 1 {
                targetStillFrontmost = false
            }
        }

        let exp = expectation(description: "stops after focus loss")
        var finalResult: PasteDispatchResult?

        controller.performSequentialPaste(
            pasteIds: [10, 20, 30],
            mode: .default,
            host: host,
            onBeforeFocusRestore: {},
            restoreFocus: { true },
            isTargetFrontmost: { targetStillFrontmost },
            onComplete: { result in
                finalResult = result
                exp.fulfill()
            }
        )

        wait(for: [exp], timeout: 2.0)

        XCTAssertEqual(host.pastedIds, [10])
        XCTAssertEqual(dispatcher.commandVCount, 1)
        XCTAssertEqual(finalResult, .pastedAutomatically(pasteId: 10))
    }

    @MainActor
    func testPerformSequentialPasteSkipsFailedIntermediateItemAndContinues() {
        let host = SequentialPasteProbeHost()
        host.failingPasteIds = [20]
        let dispatcher = RecordingPasteKeystrokeDispatcher()
        let controller = PasteActionController(
            permissionChecker: StaticAccessibilityChecker(trusted: true),
            keystrokeDispatcher: dispatcher,
            focusRestoreDelay: .milliseconds(5),
            focusPollInterval: .milliseconds(5),
            focusRestoreTimeout: .milliseconds(50),
            sequentialPasteInterval: .milliseconds(10)
        )

        let exp = expectation(description: "skips failed item")
        var finalResult: PasteDispatchResult?

        controller.performSequentialPaste(
            pasteIds: [10, 20, 30],
            mode: .default,
            host: host,
            onBeforeFocusRestore: {},
            restoreFocus: { true },
            isTargetFrontmost: { true },
            onComplete: { result in
                finalResult = result
                exp.fulfill()
            }
        )

        wait(for: [exp], timeout: 2.0)

        XCTAssertEqual(host.pastedIds, [10, 20, 30])
        XCTAssertEqual(dispatcher.commandVCount, 2)
        XCTAssertEqual(finalResult, .pastedAutomatically(pasteId: 30))
    }

    @MainActor
    func testCancelPendingSequenceStopsQueuedItemsAndAllowsImmediateNewPaste() {
        let host = SequentialPasteProbeHost()
        let dispatcher = RecordingPasteKeystrokeDispatcher()
        let controller = PasteActionController(
            permissionChecker: StaticAccessibilityChecker(trusted: true),
            keystrokeDispatcher: dispatcher,
            focusRestoreDelay: .milliseconds(5),
            focusPollInterval: .milliseconds(5),
            focusRestoreTimeout: .milliseconds(50),
            sequentialPasteInterval: .milliseconds(300)
        )

        let firstPasted = expectation(description: "first item pasted")
        let replacementDone = expectation(description: "replacement paste completes")
        var firstCompleted = false
        var replacementResult: PasteDispatchResult?

        dispatcher.onSendCommandV = { count in
            if count == 1 {
                firstPasted.fulfill()
            }
        }

        XCTAssertTrue(
            controller.performSequentialPaste(
                pasteIds: [10, 20, 30],
                mode: .default,
                host: host,
                onBeforeFocusRestore: {},
                restoreFocus: { true },
                isTargetFrontmost: { true },
                onComplete: { _ in
                    firstCompleted = true
                }
            )
        )

        wait(for: [firstPasted], timeout: 2.0)

        // While the first batch is waiting between items, an overlapping submission is rejected.
        XCTAssertTrue(controller.isPasteInFlight)
        XCTAssertFalse(
            controller.performSequentialPaste(
                pasteIds: [99],
                mode: .default,
                host: host,
                onBeforeFocusRestore: {},
                restoreFocus: { true },
                isTargetFrontmost: { true },
                onComplete: { _ in }
            )
        )

        // Reopening the Search Window cancels the pending sequence and frees the controller.
        controller.cancelPendingSequence()
        XCTAssertFalse(controller.isPasteInFlight)

        XCTAssertTrue(
            controller.performSequentialPaste(
                pasteIds: [99],
                mode: .default,
                host: host,
                onBeforeFocusRestore: {},
                restoreFocus: { true },
                isTargetFrontmost: { true },
                onComplete: { result in
                    replacementResult = result
                    replacementDone.fulfill()
                }
            )
        )

        wait(for: [replacementDone], timeout: 2.0)

        XCTAssertFalse(firstCompleted, "Cancelled sequence must not invoke stale completion callback")
        XCTAssertEqual(host.pastedIds, [10, 99])
        XCTAssertEqual(dispatcher.commandVCount, 2)
        XCTAssertEqual(replacementResult, .pastedAutomatically(pasteId: 99))
    }

    @MainActor
    func testCancelDuringInFlightSubsequentWriteSerializesNewCopyLastAndSkipsStaleCommandV() {
        let sharedQueue = DispatchQueue(label: "test.crosspaste.clipboard-write.in-flight")
        let host = SequentialPasteProbeHost()
        let secondWriteEntered = expectation(description: "second pasteSelected entered FFI")
        let releaseSecondWrite = DispatchSemaphore(value: 0)
        let copyCompleted = expectation(description: "manual copy completes after in-flight paste")

        host.onPasteSelectedStart = { pasteId in
            if pasteId == 20 {
                secondWriteEntered.fulfill()
                releaseSecondWrite.wait()
            }
        }
        host.onCopyPasteComplete = { pasteId in
            if pasteId == 99 {
                copyCompleted.fulfill()
            }
        }

        let dispatcher = RecordingPasteKeystrokeDispatcher()
        let controller = PasteActionController(
            permissionChecker: StaticAccessibilityChecker(trusted: true),
            keystrokeDispatcher: dispatcher,
            focusRestoreDelay: .milliseconds(5),
            focusPollInterval: .milliseconds(5),
            focusRestoreTimeout: .milliseconds(50),
            sequentialPasteInterval: .milliseconds(10),
            workQueue: sharedQueue
        )

        let store = HistoryStore(clipboardWriteQueue: sharedQueue)
        store.activateSubscription(host: host)

        var firstCompleted = false
        XCTAssertTrue(
            controller.performSequentialPaste(
                pasteIds: [10, 20, 30],
                mode: .default,
                host: host,
                onBeforeFocusRestore: {},
                restoreFocus: { true },
                isTargetFrontmost: { true },
                onComplete: { _ in
                    firstCompleted = true
                }
            )
        )

        // Wait until item 20 has already entered `host.pasteSelected` off the main thread.
        wait(for: [secondWriteEntered], timeout: 2.0)

        // User reopens Search Window (cancelling the batch) and manually copies card 99 while
        // item 20's FFI write is still running.
        controller.cancelPendingSequence()
        store.copyPaste(pasteId: 99)

        // Release item 20's FFI write; shared serial queue guarantees copy(99) executes strictly
        // after pasteSelected(20) so 99 ends up on the clipboard last.
        releaseSecondWrite.signal()
        wait(for: [copyCompleted], timeout: 2.0)

        // Drain a brief turn so any stray MainActor continuations from the cancelled task settle.
        let settled = expectation(description: "cancelled task settled")
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.05) {
            settled.fulfill()
        }
        wait(for: [settled], timeout: 1.0)

        XCTAssertFalse(firstCompleted)
        XCTAssertEqual(host.clipboardWriteOrder, [10, 20, 99])
        XCTAssertEqual(dispatcher.commandVCount, 1, "Only item 10 before cancellation may send Cmd+V")
        store.deactivateSubscription()
    }

    @MainActor
    func testCancelBeforeQueuedWriteStartsSkipsFFIWriteEntirely() {
        let sharedQueue = DispatchQueue(label: "test.crosspaste.clipboard-write.queued")
        let queueBlockerEntered = expectation(description: "queue blocker acquired")
        let releaseBlocker = DispatchSemaphore(value: 0)
        let queueDrained = expectation(description: "queue drained")

        sharedQueue.async {
            queueBlockerEntered.fulfill()
            releaseBlocker.wait()
        }
        wait(for: [queueBlockerEntered], timeout: 2.0)

        let host = SequentialPasteProbeHost()
        let dispatcher = RecordingPasteKeystrokeDispatcher()
        let controller = PasteActionController(
            permissionChecker: StaticAccessibilityChecker(trusted: true),
            keystrokeDispatcher: dispatcher,
            focusRestoreDelay: .milliseconds(5),
            focusPollInterval: .milliseconds(5),
            focusRestoreTimeout: .milliseconds(50),
            sequentialPasteInterval: .milliseconds(10),
            workQueue: sharedQueue
        )

        XCTAssertTrue(
            controller.performSequentialPaste(
                pasteIds: [42],
                mode: .default,
                host: host,
                onBeforeFocusRestore: {},
                restoreFocus: { true },
                isTargetFrontmost: { true },
                onComplete: { _ in }
            )
        )

        // Yield briefly so the Task enqueues its workQueue block behind the blocker, then cancel
        // before the blocker is released.
        let enqueued = expectation(description: "paste enqueued")
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.03) {
            controller.cancelPendingSequence()
            releaseBlocker.signal()
            enqueued.fulfill()
        }
        wait(for: [enqueued], timeout: 2.0)

        sharedQueue.async {
            queueDrained.fulfill()
        }
        wait(for: [queueDrained], timeout: 2.0)

        XCTAssertEqual(host.clipboardWriteOrder, [], "Cancelled queued write must be skipped before calling FFI")
        XCTAssertEqual(dispatcher.commandVCount, 0)
    }

    @MainActor
    func testSearchWindowPasteUsesUpdateCreateTimeCustomShortcutModifierWaitAndSuppression() async {
        final class AtomicCounter: @unchecked Sendable {
            private let lock = NSLock()
            private var value = 0
            func increment() -> Int {
                lock.lock()
                defer { lock.unlock() }
                value += 1
                return value
            }
            var current: Int {
                lock.lock()
                defer { lock.unlock() }
                return value
            }
        }

        let host = SequentialPasteProbeHost()
        let dispatcher = RecordingPasteKeystrokeDispatcher()
        let waitCounter = AtomicCounter()
        var suppressCalls = 0

        let controller = PasteActionController(
            permissionChecker: StaticAccessibilityChecker(trusted: true),
            keystrokeDispatcher: dispatcher,
            focusRestoreDelay: .zero,
            focusPollInterval: .milliseconds(5),
            focusRestoreTimeout: .milliseconds(50),
            sequentialPasteInterval: .milliseconds(10),
            waitForModifiersRelease: {
                _ = waitCounter.increment()
            }
        )

        let customSpec: (keyCode: CGKeyCode, flags: CGEventFlags) = (9, [.maskCommand, .maskShift])
        let done = expectation(description: "custom search paste finished")
        let started = controller.performSequentialPaste(
            pasteIds: [11, 22],
            mode: .default,
            host: host,
            onBeforeFocusRestore: {},
            restoreFocus: { true },
            isTargetFrontmost: { true },
            onComplete: { result in
                XCTAssertEqual(result, .pastedAutomatically(pasteId: 22))
                done.fulfill()
            },
            pasteSpec: customSpec,
            onBeforeSendKeystroke: {
                suppressCalls += 1
            }
        )
        XCTAssertTrue(started)
        await fulfillment(of: [done], timeout: 2.0)

        XCTAssertEqual(host.pastedIds, [11, 22])
        XCTAssertEqual(host.updateCreateTimeFlags, [true, true])
        XCTAssertEqual(waitCounter.current, 1)
        XCTAssertEqual(suppressCalls, 2)
        XCTAssertEqual(dispatcher.specs.count, 2)
        XCTAssertEqual(dispatcher.specs[0].0, customSpec.keyCode)
        XCTAssertEqual(dispatcher.specs[0].1, customSpec.flags)
    }

    func testSystemPasteKeystrokeDeviceModifierBitsAndConditionalWaiter() async {
        final class PollCounter: @unchecked Sendable {
            private let lock = NSLock()
            private var value = 0
            func next() -> Int {
                lock.lock()
                defer { lock.unlock() }
                value += 1
                return value
            }
            var current: Int {
                lock.lock()
                defer { lock.unlock() }
                return value
            }
        }

        let cmdShift = SystemPasteKeystrokeDispatcher.withDeviceModifierBits([.maskCommand, .maskShift])
        XCTAssertTrue(cmdShift.contains(.maskCommand))
        XCTAssertTrue(cmdShift.contains(CGEventFlags(rawValue: 0x08)))
        XCTAssertTrue(cmdShift.contains(.maskShift))
        XCTAssertTrue(cmdShift.contains(CGEventFlags(rawValue: 0x02)))
        XCTAssertFalse(cmdShift.contains(CGEventFlags(rawValue: 0x20)))
        XCTAssertFalse(cmdShift.contains(CGEventFlags(rawValue: 0x01)))

        let altCtrl = SystemPasteKeystrokeDispatcher.withDeviceModifierBits([.maskAlternate, .maskControl])
        XCTAssertTrue(altCtrl.contains(CGEventFlags(rawValue: 0x20)))
        XCTAssertTrue(altCtrl.contains(CGEventFlags(rawValue: 0x01)))

        // When no modifiers are held, waitIfModifiersHeld skips deliveryDelay entirely.
        let start = ContinuousClock.now
        await ShortcutKeyReleaseWaiter.waitIfModifiersHeld(
            timeout: .milliseconds(200),
            pollInterval: .milliseconds(10),
            deliveryDelay: .milliseconds(150),
            readFlags: { [] }
        )
        XCTAssertLessThan(start.duration(to: .now), .milliseconds(100))

        // When Ctrl is held and then released, waitIfModifiersHeld polls until cleared.
        let polls = PollCounter()
        await ShortcutKeyReleaseWaiter.waitIfModifiersHeld(
            timeout: .milliseconds(200),
            pollInterval: .milliseconds(5),
            deliveryDelay: .zero,
            readFlags: {
                polls.next() < 3 ? .maskControl : []
            }
        )
        XCTAssertGreaterThanOrEqual(polls.current, 3)
    }

    // MARK: - First Launch & TutorialButton (Kotlin CrossPasteWindowsTest + TutorialButton parity)

    func testFirstLaunchHandlerMatchesKotlinRules() {
        var actions: [String] = []
        FirstLaunchHandler.handleFirstLaunch(
            firstLaunch: true,
            firstLaunchCompleted: false,
            showMainWindow: { actions.append("show") },
            markFirstLaunchCompleted: { actions.append("complete") }
        )
        XCTAssertEqual(actions, ["show", "complete"])

        actions.removeAll()
        FirstLaunchHandler.handleFirstLaunch(
            firstLaunch: false,
            firstLaunchCompleted: false,
            showMainWindow: { actions.append("show") },
            markFirstLaunchCompleted: { actions.append("complete") }
        )
        XCTAssertTrue(actions.isEmpty)

        FirstLaunchHandler.handleFirstLaunch(
            firstLaunch: true,
            firstLaunchCompleted: true,
            showMainWindow: { actions.append("show") },
            markFirstLaunchCompleted: { actions.append("complete") }
        )
        XCTAssertTrue(actions.isEmpty)
    }

    func testTutorialVisibilityAndLocalizedURLs() {
        XCTAssertTrue(
            FirstLaunchHandler.shouldShowTutorialButton(
                firstLaunchCompleted: true,
                showTutorialConfig: true
            )
        )
        XCTAssertFalse(
            FirstLaunchHandler.shouldShowTutorialButton(
                firstLaunchCompleted: false,
                showTutorialConfig: true
            )
        )
        XCTAssertFalse(
            FirstLaunchHandler.shouldShowTutorialButton(
                firstLaunchCompleted: true,
                showTutorialConfig: false
            )
        )

        XCTAssertEqual(
            CrossPasteWebURLBuilder.tutorialURL(localeCode: "zh")?.absoluteString,
            "https://crosspaste.com/tutorial/pasteboard"
        )
        XCTAssertEqual(
            CrossPasteWebURLBuilder.tutorialURL(localeCode: "en")?.absoluteString,
            "https://crosspaste.com/en/tutorial/pasteboard"
        )
        XCTAssertEqual(
            CrossPasteWebURLBuilder.tutorialURL(localeCode: "ja")?.absoluteString,
            "https://crosspaste.com/ja/tutorial/pasteboard"
        )
        XCTAssertEqual(
            CrossPasteWebURLBuilder.tutorialURL(localeCode: "es")?.absoluteString,
            "https://crosspaste.com/es/tutorial/pasteboard"
        )
        XCTAssertEqual(
            CrossPasteWebURLBuilder.tutorialURL(localeCode: "zh-Hant")?.absoluteString,
            "https://crosspaste.com/en/tutorial/pasteboard"
        )
        XCTAssertEqual(
            CrossPasteWebURLBuilder.tutorialURL(localeCode: "fr")?.absoluteString,
            "https://crosspaste.com/en/tutorial/pasteboard"
        )
    }

    @MainActor
    func testOpenTutorialAndDismissOpensLocalizedURLAndPersistsShowTutorialFalse() {
        let localeStore = LocaleStore(initialLocale: "zh")
        let settingsStore = SettingsStore(allowOfflineMutations: true)
        XCTAssertTrue(settingsStore.snapshot.showTutorial)

        var openedURLs: [URL] = []
        TutorialButton.openTutorialAndDismiss(
            localeStore: localeStore,
            settingsStore: settingsStore,
            openURL: { openedURLs.append($0) }
        )

        XCTAssertEqual(openedURLs.map(\.absoluteString), ["https://crosspaste.com/tutorial/pasteboard"])
        XCTAssertFalse(settingsStore.snapshot.showTutorial)
        XCTAssertFalse(
            FirstLaunchHandler.shouldShowTutorialButton(
                firstLaunchCompleted: true,
                showTutorialConfig: settingsStore.snapshot.showTutorial
            )
        )
    }

    @MainActor
    func testHistoryPanelAndMainWindowRenderWithTutorialButtonEnabled() {
        let localeStore = LocaleStore()
        let settingsStore = SettingsStore(allowOfflineMutations: true)
        let historyStore = HistoryStore(localeStore: localeStore)
        let router = MainWindowRouter(initialRoute: .devices)

        let searchHost = NSHostingView(
            rootView: HistoryPanelView(
                store: historyStore,
                focusToken: 1,
                previousAppName: "Notes",
                showTutorialButton: true,
                onSelectPaste: { _, _ in },
                onPasteSelected: { _, _ in },
                onOpenTutorial: {},
                onClose: {}
            )
        )
        searchHost.frame = NSRect(x: 0, y: 0, width: 1280, height: 332)
        searchHost.layoutSubtreeIfNeeded()
        XCTAssertGreaterThan(searchHost.frame.width, 0)

        let mainHost = NSHostingView(
            rootView: MainWindowView(
                localeStore: localeStore,
                settingsStore: settingsStore,
                devicesStore: DevicesStore(),
                notificationStore: NotificationStore(),
                router: router,
                alwaysOnTop: false,
                firstLaunchCompleted: true,
                onOpenTutorial: {},
                onToggleAlwaysOnTop: {},
                onPreviewSearchWindowHeight: { _ in },
                onEndSearchWindowHeightPreview: {},
                onQuit: {}
            )
        )
        mainHost.frame = NSRect(x: 0, y: 0, width: 600, height: 700)
        mainHost.layoutSubtreeIfNeeded()
        XCTAssertGreaterThan(mainHost.frame.height, 0)
    }
}

private struct StaticAccessibilityChecker: AccessibilityPermissionChecking {
    let trusted: Bool
    func isAccessibilityTrusted() -> Bool { trusted }
}

private final class RecordingPasteKeystrokeDispatcher: PasteKeystrokeDispatching, @unchecked Sendable {
    private let lock = NSLock()
    private var count = 0
    private var dispatchedSpecs: [(CGKeyCode, CGEventFlags)] = []
    var onSendCommandV: ((Int) -> Void)?

    var commandVCount: Int {
        lock.lock()
        defer { lock.unlock() }
        return count
    }

    var specs: [(CGKeyCode, CGEventFlags)] {
        lock.lock()
        defer { lock.unlock() }
        return dispatchedSpecs
    }

    func sendCommandV() {
        let next: Int = {
            lock.lock()
            defer { lock.unlock() }
            count += 1
            return count
        }()
        onSendCommandV?(next)
    }

    func sendPasteKeystroke(keyCode: CGKeyCode, flags: CGEventFlags) {
        lock.lock()
        dispatchedSpecs.append((keyCode, flags))
        lock.unlock()
        sendCommandV()
    }
}

private final class SequentialPasteProbeHost: AppHostProtocol, @unchecked Sendable {
    private let lock = NSLock()
    private var recordedIds: [Int64] = []
    private var recordedWrites: [Int64] = []
    private var recordedUpdateCreateTimes: [Bool] = []
    var failingPasteIds: Set<Int64> = []
    var onPasteSelectedStart: ((Int64) -> Void)?
    var onCopyPasteComplete: ((Int64) -> Void)?

    var pastedIds: [Int64] {
        lock.lock()
        defer { lock.unlock() }
        return recordedIds
    }

    var updateCreateTimeFlags: [Bool] {
        lock.lock()
        defer { lock.unlock() }
        return recordedUpdateCreateTimes
    }

    var clipboardWriteOrder: [Int64] {
        lock.lock()
        defer { lock.unlock() }
        return recordedWrites
    }

    func pasteSelected(pasteId: Int64, mode: PasteWriteMode) throws -> PasteWriteOutcome {
        onPasteSelectedStart?(pasteId)
        lock.lock()
        recordedIds.append(pasteId)
        recordedWrites.append(pasteId)
        let shouldFail = failingPasteIds.contains(pasteId)
        lock.unlock()
        if shouldFail {
            return PasteWriteOutcome(pasteId: pasteId, writtenToClipboard: false, readyToPaste: false)
        }
        return PasteWriteOutcome(pasteId: pasteId, writtenToClipboard: true, readyToPaste: true)
    }

    // Minimal stubs for unused AppHostProtocol members
    func addDeviceManually(ip: String, port: UInt16) throws -> AddDeviceOutcome {
        throw NSError(domain: "SequentialPasteProbeHost", code: 0)
    }
    func appInstanceId() -> String { "probe" }
    func appVersion() -> String { "3.0.0" }
    func isFirstLaunch() -> Bool { false }
    func blockNearbyDevice(appInstanceId: String) throws {}
    func cancelCut(pasteId: Int64) throws {}
    func checkStorageMigrationPath(path: String) throws -> String? { nil }
    func clearSavedNotifications() throws -> NotificationCenterSnapshot {
        NotificationCenterSnapshot(revision: 1, loaded: true, entries: [], hasSavedNotifications: false)
    }
    func clearUntaggedPastes() throws -> UInt64 { 0 }
    func consumeDroppedContent(payload: DroppedPastePayload) throws -> Int64? { nil }
    func copyPaste(pasteId: Int64, mode: PasteWriteMode, updateCreateTime: Bool) throws -> PasteWriteOutcome {
        if updateCreateTime {
            lock.lock()
            recordedUpdateCreateTimes.append(true)
            lock.unlock()
            return try pasteSelected(pasteId: pasteId, mode: mode)
        }
        lock.lock()
        recordedUpdateCreateTimes.append(false)
        recordedWrites.append(pasteId)
        lock.unlock()
        onCopyPasteComplete?(pasteId)
        return PasteWriteOutcome(pasteId: pasteId, writtenToClipboard: true, readyToPaste: true)
    }
    func createTag(name: String, color: Int64) throws -> PasteTagViewModel {
        PasteTagViewModel(id: 1, name: name, color: color, sortOrder: 1)
    }
    func currentDevices() throws -> DevicesSnapshot { DevicesStore.defaultSnapshot() }
    func currentLocale() -> LocaleSnapshot {
        LocaleSnapshot(locale: "en", legacyCode: "en", displayName: "English", layoutDirection: .leftToRight, revision: 1)
    }
    func currentNetworkInterfaces() throws -> NetworkInterfacesSnapshot {
        NetworkInterfacesSnapshot(revision: 1, interfaces: [])
    }
    func currentPlugins() throws -> PluginListSnapshot {
        PluginListSnapshot(revision: 1, pluginsDirectory: "/tmp/plugins", plugins: [])
    }
    func currentSavedNotifications() -> NotificationCenterSnapshot {
        NotificationCenterSnapshot(revision: 1, loaded: true, entries: [], hasSavedNotifications: false)
    }
    func currentSettings() throws -> SettingsSnapshot { SettingsStore.defaultSnapshot() }
    func currentShortcuts() throws -> ShortcutsSnapshot { CrossPasteFFI.defaultShortcutsSnapshot() }
    func cutPaste(pasteId: Int64, undoDelayMs: Int64) throws -> PasteWriteOutcome {
        PasteWriteOutcome(pasteId: pasteId, writtenToClipboard: true, readyToPaste: false)
    }
    func deletePaste(pasteId: Int64) throws {}
    func deleteTag(tagId: Int64) throws {}
    func distinctPasteSources() throws -> [String] { [] }
    func exportPastes(request: ExportRequest, listener: TransferProgressListener?) throws -> ExportResult { .empty }
    func formatRelativeTimes(timestampsMs: [Int64]) -> [RelativeTime] { [] }
    func getPasteDetail(pasteId: Int64) throws -> PasteDetailViewModel {
        throw NSError(domain: "SequentialPasteProbeHost", code: 0)
    }
    func getPasteTags(pasteId: Int64) throws -> [Int64] { [] }
    func getStorageStatistics(taggedOnly: Bool) throws -> StorageStatisticsViewModel {
        throw NSError(domain: "SequentialPasteProbeHost", code: 0)
    }
    func ignoreVerifyDevice(appInstanceId: String) throws {}
    func importPastes(archivePath: String, listener: TransferProgressListener?) throws -> ImportResult {
        .failed(message: "unused")
    }
    func isRunning() -> Bool { true }
    func listConnectedDevices() throws -> [ConnectedDeviceViewModel] { [] }
    func listTags() throws -> [PasteTagViewModel] { [] }
    func loadChangelogEntries() -> [ChangelogEntry] { [] }
    func loadPasteForEdit(pasteId: Int64) throws -> PasteEditSession {
        throw NSError(domain: "SequentialPasteProbeHost", code: 0)
    }
    func loadSavedNotifications() throws -> NotificationCenterSnapshot {
        NotificationCenterSnapshot(revision: 1, loaded: true, entries: [], hasSavedNotifications: false)
    }
    func migrateStorageAndShutdown(targetPath: String) throws {}
    func notifyNetworkChanged() throws {}
    func notifySystemWake() throws {}
    func pairNearbyDevice(appInstanceId: String) throws {}
    func pairingQrStart() throws {}
    func pairingQrStop() throws {}
    func pairingV3Cancel(sessionId: String) throws -> Bool { false }
    func pairingV3CloseAcceptanceWindow() throws {}
    func pairingV3Dismiss(sessionId: String) throws -> Bool { false }
    func pairingV3OpenAcceptanceWindow() throws {}
    func pairingV3Recover(sessionId: String) throws -> PairingV3UiResult {
        throw NSError(domain: "SequentialPasteProbeHost", code: 0)
    }
    func pairingV3Reject(sessionId: String) throws -> Bool { false }
    func pairingV3RenewAcceptanceWindow() throws {}
    func pairingV3Restart(sessionId: String, peerAppInstanceId: String) throws -> PairingV3UiResult {
        throw NSError(domain: "SequentialPasteProbeHost", code: 0)
    }
    func pairingV3Start(peerAppInstanceId: String) throws -> PairingV3UiResult {
        throw NSError(domain: "SequentialPasteProbeHost", code: 0)
    }
    func pairingV3SubmitPin(sessionId: String, pin: String) throws -> PairingV3UiResult {
        throw NSError(domain: "SequentialPasteProbeHost", code: 0)
    }
    func pluginsDirectory() throws -> String { "/tmp/plugins" }
    func prepareShortcutPaste(kind: ShortcutPasteKind) throws -> PasteWriteOutcome? { nil }
    func queryHistoryPage(query: HistoryQuery) throws -> HistorySnapshot {
        HistorySnapshot(revision: 1, queryGeneration: query.generation, items: [], nextCursor: nil, hasMore: false)
    }
    func refreshAllDevices() throws {}
    func refreshDevice(appInstanceId: String) throws {}
    func refreshNearbyDevices() throws {}
    func reloadPlugins() throws -> PluginListSnapshot {
        PluginListSnapshot(revision: 1, pluginsDirectory: "/tmp/plugins", plugins: [])
    }
    func removeDevice(appInstanceId: String) throws {}
    func renameTag(tagId: Int64, name: String) throws {}
    func reorderTags(orderedIds: [Int64]) throws {}
    func resolveSourceIconPath(source: String) throws -> String? { nil }
    func runPluginOnPaste(directoryPath: String, pasteId: Int64, actionId: String?) throws -> PluginRunResult {
        PluginRunResult(openedUrl: nil)
    }
    func openServicePluginSettings(directoryPath: String) throws {}
    func restartServicePlugin(directoryPath: String) throws -> PluginListSnapshot {
        PluginListSnapshot(revision: 1, pluginsDirectory: "", plugins: [])
    }
    func saveNotification(
        titleKey: String,
        messageKey: String?,
        messageType: NotificationMessageType,
        onceKey: String?,
        messageArgs: [String]
    ) throws -> Bool { false }
    func searchWindowHeight() -> UInt32 { 332 }
    func seedChangelogVersionIfNeeded() throws -> SettingsSnapshot { SettingsStore.defaultSnapshot() }
    func sendNotification(title: String, message: String?, messageType: NotificationMessageType, durationMs: UInt64?) throws {}
    func setLocale(locale: String) throws -> LocaleSnapshot { currentLocale() }
    func setPluginEnabled(directoryPath: String, enabled: Bool, approval: PluginEnableApproval?) throws -> PluginListSnapshot {
        PluginListSnapshot(revision: 1, pluginsDirectory: "/tmp/plugins", plugins: [])
    }
    func shortcutKeyCatalog() -> [ShortcutKeyViewModel] { CrossPasteFFI.shortcutKeyCatalog() }
    func shutdown() {}
    func subscribeDevices(listener: DevicesListener) throws -> DevicesSubscriptionHandle {
        throw NSError(domain: "SequentialPasteProbeHost", code: 0)
    }
    func subscribeHistory(initialQuery: HistoryQuery, listener: HistoryListener) throws -> SubscriptionHandle {
        throw NSError(domain: "SequentialPasteProbeHost", code: 0)
    }
    func subscribeLocale(listener: LocaleListener) throws -> LocaleSubscriptionHandle {
        throw NSError(domain: "SequentialPasteProbeHost", code: 0)
    }
    func subscribeNetworkInterfaces(listener: NetworkInterfacesListener) throws -> NetworkInterfacesSubscriptionHandle {
        throw NSError(domain: "SequentialPasteProbeHost", code: 0)
    }
    func currentSyncProgress() throws -> SyncProgressSnapshot {
        SyncProgressSnapshot(revision: 1, items: [])
    }
    func subscribeSyncProgress(listener: SyncProgressListener) throws -> SyncProgressSubscriptionHandle {
        throw NSError(domain: "SequentialPasteProbeHost", code: 0)
    }
    func subscribeNotifications(listener: NotificationListener) throws -> NotificationSubscriptionHandle {
        throw NSError(domain: "SequentialPasteProbeHost", code: 0)
    }
    func subscribePlugins(listener: PluginsListener) throws -> PluginsSubscriptionHandle {
        throw NSError(domain: "SequentialPasteProbeHost", code: 0)
    }
    func subscribeSavedNotifications(listener: NotificationCenterListener) throws -> NotificationCenterSubscriptionHandle {
        throw NSError(domain: "SequentialPasteProbeHost", code: 0)
    }
    func subscribeSettings(listener: SettingsListener) throws -> SettingsSubscriptionHandle {
        throw NSError(domain: "SequentialPasteProbeHost", code: 0)
    }
    func subscribeShortcuts(listener: ShortcutsListener) throws -> ShortcutsSubscriptionHandle {
        throw NSError(domain: "SequentialPasteProbeHost", code: 0)
    }
    func supportedLocales() -> [LocaleInfo] { CrossPasteFFI.supportedLocales() }
    func syncPasteToDevice(pasteId: Int64, targetAppInstanceId: String) throws {}
    func syncStatus() -> SyncStatus { .running(port: 13129) }
    func toVerifyDevice(appInstanceId: String) throws {}
    func togglePasteTag(pasteId: Int64, tagId: Int64) throws -> [Int64] { [] }
    func translate(key: String, args: [TextArg]) -> String { key }
    func unblockDevice(appInstanceId: String) throws -> Bool { false }
    func updateDeviceAllowReceive(appInstanceId: String, allowReceive: Bool) throws {}
    func updateDeviceAllowSend(appInstanceId: String, allowSend: Bool) throws {}
    func updateDeviceNoteName(appInstanceId: String, noteName: String) throws {}
    func updatePasteRichTextContent(pasteId: Int64, document: RichTextDocument, originalContentHash: String) throws -> PasteEditOutcome {
        throw NSError(domain: "SequentialPasteProbeHost", code: 0)
    }
    func updatePasteColor(pasteId: Int64, newColorArgb: Int32, originalColorArgb: Int32) throws -> PasteEditOutcome {
        throw NSError(domain: "SequentialPasteProbeHost", code: 0)
    }
    func prepareRtfTempFile(pasteId: Int64) throws -> String {
        throw NSError(domain: "SequentialPasteProbeHost", code: 0)
    }
    func recordExtractedText(text: String) throws -> PasteWriteOutcome? {
        throw NSError(domain: "SequentialPasteProbeHost", code: 0)
    }
    func updatePasteTextContent(pasteId: Int64, text: String, originalContentHash: String) throws -> PasteEditOutcome {
        throw NSError(domain: "SequentialPasteProbeHost", code: 0)
    }
    func updatePasteTitle(pasteId: Int64, title: String) throws {}
    func updateSettings(patch: SettingsPatch) throws -> SettingsSnapshot { SettingsStore.defaultSnapshot() }
    func updateShortcut(action: ShortcutAction, keyCodes: [Int32]) throws -> ShortcutUpdateResult {
        .updated(snapshot: CrossPasteFFI.defaultShortcutsSnapshot())
    }
    func updateTagColor(tagId: Int64, color: Int64) throws {}
    func validateLargeFileDestination(path: String) -> String? { nil }
}
