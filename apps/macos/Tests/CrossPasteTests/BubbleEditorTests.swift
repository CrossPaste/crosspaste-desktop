import AppKit
@testable import CrossPasteCore
import CrossPasteFFI
import XCTest

final class BubbleEditorTests: XCTestCase {
    // MARK: - Bubble Window Placement (1:1 with Kotlin BubbleWindowPlacementTest.kt)

    func testBubbleCentersOnItemWhenItFits() {
        XCTAssertEqual(
            BubbleWindowMetrics.bubblePositionX(searchX: 100, searchWidth: 1280, bubbleWidth: 480, itemCenterX: 500),
            360
        )
    }

    func testBubbleClampsToBothEdgesOfSearchWindow() {
        XCTAssertEqual(
            BubbleWindowMetrics.bubblePositionX(searchX: 100, searchWidth: 1280, bubbleWidth: 480, itemCenterX: 0),
            100
        )
        XCTAssertEqual(
            BubbleWindowMetrics.bubblePositionX(searchX: 100, searchWidth: 1280, bubbleWidth: 480, itemCenterX: 1280),
            900
        )
    }

    func testBubbleCentersInSearchWindowWithoutItem() {
        XCTAssertEqual(
            BubbleWindowMetrics.bubblePositionX(searchX: 100, searchWidth: 1280, bubbleWidth: 480, itemCenterX: nil),
            500
        )
    }

    func testOversizedBubbleAlignsLeftForAnyItemPosition() {
        for center: CGFloat? in [nil, 0, 640, 1280] {
            XCTAssertEqual(
                BubbleWindowMetrics.bubblePositionX(searchX: 100, searchWidth: 1280, bubbleWidth: 1320, itemCenterX: center),
                100
            )
            XCTAssertEqual(
                BubbleWindowMetrics.bubblePositionX(searchX: -1280, searchWidth: 1280, bubbleWidth: 1320, itemCenterX: center),
                -1280
            )
        }
    }

    func testEqualOrZeroAvailableWidthKeepsClampRangeValid() {
        XCTAssertEqual(
            BubbleWindowMetrics.bubblePositionX(searchX: 100, searchWidth: 480, bubbleWidth: 480, itemCenterX: nil),
            100
        )
        XCTAssertEqual(
            BubbleWindowMetrics.bubblePositionX(searchX: 100, searchWidth: 0, bubbleWidth: 480, itemCenterX: nil),
            100
        )
    }

    func testBubbleAppKitPlacementPositionsTailFourPointsAboveCardStrip() {
        let searchFrame = NSRect(x: 0, y: 0, width: 1440, height: 332)
        let screenVisible = NSRect(x: 0, y: 0, width: 1440, height: 900)

        let centered = BubbleWindowMetrics.placement(
            searchFrame: searchFrame,
            itemCenterX: 720,
            visibleScreenFrame: screenVisible
        )
        XCTAssertEqual(centered.frame.width, 480)
        XCTAssertEqual(centered.frame.height, 372)
        XCTAssertEqual(centered.frame.minX, 480)
        // Card strip top = 332 - 64 = 268; tail tip = 268 + 4 = 272.
        XCTAssertEqual(centered.frame.minY, 272)
        XCTAssertEqual(centered.tailCenterFraction, 0.5, accuracy: 0.001)

        // Left-clamped card shifts tail left (clamped to 0.1 minimum).
        let leftClamped = BubbleWindowMetrics.placement(
            searchFrame: searchFrame,
            itemCenterX: 30,
            visibleScreenFrame: screenVisible
        )
        XCTAssertEqual(leftClamped.frame.minX, 0)
        XCTAssertEqual(leftClamped.tailCenterFraction, 0.1, accuracy: 0.001)

        // Right-clamped card shifts tail right (clamped to 0.9 maximum).
        let rightClamped = BubbleWindowMetrics.placement(
            searchFrame: searchFrame,
            itemCenterX: 1410,
            visibleScreenFrame: screenVisible
        )
        XCTAssertEqual(rightClamped.frame.minX, 960)
        XCTAssertEqual(rightClamped.tailCenterFraction, 0.9, accuracy: 0.001)
    }

    // MARK: - EditHistoryStack (1:1 with Kotlin TextEditHistoryTest.kt)

    func testEditHistoryUndoRedoAndBoundedCapacity() {
        var history = EditHistoryStack(initial: "v0", maxSize: 3)
        XCTAssertFalse(history.canUndo)
        XCTAssertFalse(history.canRedo)

        history.push("v0") // no-op duplicate
        XCTAssertFalse(history.canUndo)

        history.push("v1")
        history.push("v2")
        history.push("v3") // evicts v0 because maxSize == 3
        XCTAssertEqual(history.current, "v3")
        XCTAssertEqual(history.undo(), "v2")
        XCTAssertEqual(history.undo(), "v1")
        XCTAssertNil(history.undo())

        XCTAssertEqual(history.redo(), "v2")
        history.push("v2-branch") // discards v3
        XCTAssertFalse(history.canRedo)
        XCTAssertEqual(history.current, "v2-branch")
    }

    // MARK: - HTML Background & Ink Contrast (1:1 with PasteHtmlEditContentView.kt)

    func testHtmlEditorContrastMatchesKotlinLogic() {
        let lightTheme = CrossPasteTheme.light
        let darkTheme = CrossPasteTheme.dark

        // Dark HTML background inside Light theme flips ink to light background token.
        let darkBgInLight = BubbleColorAccessibility.resolveHtmlEditorColors(
            htmlBackgroundArgb: Int32(bitPattern: 0xFF1E_1E1E),
            theme: lightTheme
        )
        XCTAssertEqual(darkBgInLight.backgroundArgb, 0xFF1E_1E1E)
        XCTAssertEqual(darkBgInLight.defaultTextArgb, lightTheme.palette.scheme.background)

        // Mid-tone gray (#A0A0A0) stays treated as a light background (BT.601 sRGB luma ~0.627),
        // preserving high-contrast dark ink in Light theme and dark ink in Dark theme.
        XCTAssertFalse(BubbleColorAccessibility.isDarkColor(argb: 0xFFA0_A0A0))
        let midGrayInLight = BubbleColorAccessibility.resolveHtmlEditorColors(
            htmlBackgroundArgb: Int32(bitPattern: 0xFFA0_A0A0),
            theme: lightTheme
        )
        XCTAssertEqual(midGrayInLight.backgroundArgb, 0xFFA0_A0A0)
        XCTAssertEqual(midGrayInLight.defaultTextArgb, lightTheme.palette.scheme.onBackground)

        let midGrayInDark = BubbleColorAccessibility.resolveHtmlEditorColors(
            htmlBackgroundArgb: Int32(bitPattern: 0xFFA0_A0A0),
            theme: darkTheme
        )
        XCTAssertEqual(midGrayInDark.backgroundArgb, 0xFFA0_A0A0)
        XCTAssertEqual(midGrayInDark.defaultTextArgb, darkTheme.palette.scheme.background)

        // Transparent / nil background falls back to sectionCardBackground so the editor area
        // contrasts clearly with the bubble window shell (`contentBackground`).
        let transparentInDark = BubbleColorAccessibility.resolveHtmlEditorColors(
            htmlBackgroundArgb: 0,
            theme: darkTheme
        )
        XCTAssertEqual(transparentInDark.backgroundArgb, darkTheme.palette.ui.sectionCardBackground)
        XCTAssertNotEqual(transparentInDark.backgroundArgb, darkTheme.palette.ui.contentBackground)
        XCTAssertEqual(transparentInDark.defaultTextArgb, darkTheme.palette.scheme.onBackground)

        let transparentInLight = BubbleColorAccessibility.resolveHtmlEditorColors(
            htmlBackgroundArgb: nil,
            theme: lightTheme
        )
        XCTAssertEqual(transparentInLight.backgroundArgb, lightTheme.palette.ui.sectionCardBackground)
        XCTAssertNotEqual(transparentInLight.backgroundArgb, lightTheme.palette.ui.contentBackground)
        XCTAssertEqual(transparentInLight.defaultTextArgb, lightTheme.palette.scheme.onBackground)
    }

    // MARK: - Native NSAttributedString <-> RichTextDocument Adapter (No WebKit)

    func testRichTextAdapterRoundTripsLineBreaksMarkupAndOmittedResources() {
        let html = """
        <html>
          <head><title>Ignored</title><style>p{color:red}</style></head>
          <body>
            <p>Line 1</p>
            <p><br></p>
            <p>Use &lt;b&gt;literal&lt;/b&gt; &amp; <img src="x.png"/><b>bold</b></p>
          </body>
        </html>
        """
        let doc = CrossPasteFFI.parseHtmlToRichText(html: html)
        let baseFont = NSFont.systemFont(ofSize: 15)
        let defaultColor = NSColor(argb: 0xFF11_1111)

        let attributed = RichTextAttributedAdapter.toAttributedString(
            document: doc,
            baseFont: baseFont,
            defaultTextColor: defaultColor
        )
        let roundTripped = RichTextAttributedAdapter.fromAttributedString(
            attributed,
            defaultTextColor: defaultColor
        )

        XCTAssertEqual(roundTripped, doc)
        XCTAssertEqual(
            CrossPasteFFI.richTextToPlainText(document: roundTripped),
            "Line 1\n\nUse <b>literal</b> & bold"
        )
        let serialized = CrossPasteFFI.richTextToHtml(document: roundTripped)
        XCTAssertEqual(
            serialized,
            "<p>Line 1</p><p><br></p><p>Use &lt;b&gt;literal&lt;/b&gt; &amp; <b>bold</b></p>"
        )
    }

    func testRichTextAdapterRoundTripsUnicodeEmojiAndCjkStyledRuns() {
        let inputHtml = """
        <html>
         <head>
          <meta charset="UTF-8">
          <meta http-equiv="Content-Type" content="text/html; charset=UTF-8">
         </head>
         <body>
          <p><span style="color: #1A73E8;"><b>免费核心功能</b></span>：🎉👨‍👩‍👧‍👦 <i><u>日本語テスト</u></i></p>
          <p><span style="background-color: #FFEB3B;"><s>한국어 &amp; 🚀</s></span></p>
         </body>
        </html>
        """
        let doc = CrossPasteFFI.parseHtmlToRichText(html: inputHtml)
        let baseFont = NSFont.systemFont(ofSize: 15)
        let defaultColor = NSColor(argb: 0xFF1F_1F1F)

        let attributed = RichTextAttributedAdapter.toAttributedString(
            document: doc,
            baseFont: baseFont,
            defaultTextColor: defaultColor
        )
        let roundTripped = RichTextAttributedAdapter.fromAttributedString(
            attributed,
            defaultTextColor: defaultColor
        )

        XCTAssertEqual(roundTripped, doc)
        XCTAssertEqual(
            CrossPasteFFI.richTextToPlainText(document: roundTripped),
            "免费核心功能：🎉👨‍👩‍👧‍👦 日本語テスト\n한국어 & 🚀"
        )
    }

    @MainActor
    func testNativeTextViewFormattingTogglesProduceCanonicalHtml() {
        let baseFont = NSFont.systemFont(ofSize: 15)
        let defaultColor = NSColor(argb: 0xFF00_0000)
        let initialDoc = CrossPasteFFI.parseHtmlToRichText(html: "<p>Hello 世界 🚀</p>")

        let textView = NSTextView(frame: NSRect(x: 0, y: 0, width: 400, height: 200))
        textView.isRichText = true
        textView.textStorage?.setAttributedString(
            RichTextAttributedAdapter.toAttributedString(
                document: initialDoc,
                baseFont: baseFont,
                defaultTextColor: defaultColor
            )
        )

        // Select "世界 🚀" (UTF-16 range: "Hello " is 6 units; "世界 🚀" is 2 + 1 + 2 = 5 units).
        textView.setSelectedRange(NSRange(location: 6, length: 5))
        XCTAssertTrue(RichTextAttributedAdapter.toggleFormatting(.bold, in: textView, baseFont: baseFont))
        XCTAssertTrue(RichTextAttributedAdapter.toggleFormatting(.underline, in: textView, baseFont: baseFont))
        XCTAssertTrue(RichTextAttributedAdapter.toggleFormatting(.strikethrough, in: textView, baseFont: baseFont))

        let active = RichTextAttributedAdapter.activeFormattingState(for: textView)
        XCTAssertTrue(active.bold)
        XCTAssertFalse(active.italic)
        XCTAssertTrue(active.underline)
        XCTAssertTrue(active.strikethrough)

        let editedDoc = RichTextAttributedAdapter.fromAttributedString(
            textView.textStorage!,
            defaultTextColor: defaultColor
        )
        XCTAssertEqual(
            CrossPasteFFI.richTextToHtml(document: editedDoc),
            "<p>Hello <b><u><s>世界 🚀</s></u></b></p>"
        )

        // Toggling bold again turns it off cleanly.
        XCTAssertTrue(RichTextAttributedAdapter.toggleFormatting(.bold, in: textView, baseFont: baseFont))
        let afterUnbold = RichTextAttributedAdapter.fromAttributedString(
            textView.textStorage!,
            defaultTextColor: defaultColor
        )
        XCTAssertEqual(
            CrossPasteFFI.richTextToHtml(document: afterUnbold),
            "<p>Hello <u><s>世界 🚀</s></u></p>"
        )
    }

    @MainActor
    func testBubblePanelEscapeCallbackClosesBubbleEvenWhileLoading() {
        let localeStore = LocaleStore()
        let controller = BubbleWindowController(localeStore: localeStore)
        var closedRestoreFocus: Bool?
        controller.onClosed = { restore in
            closedRestoreFocus = restore
        }

        let searchPanel = CrossPastePanel(contentRect: NSRect(x: 0, y: 0, width: 1200, height: 332))
        controller.store.isLoading = true
        controller.updateAnchor(searchFrame: searchPanel.frame, itemCenterX: 400)
        controller.window.orderFrontRegardless()
        XCTAssertTrue(controller.isVisible)

        controller.window.cancelOperation(nil)
        XCTAssertFalse(controller.isVisible)
        XCTAssertEqual(closedRestoreFocus, true)
    }

    // MARK: - Regression Tests for P1 Fixes

    func testMonacoFontPreservesBoldAndItalicAcrossRoundTrip() throws {
        let monaco = try XCTUnwrap(NSFont(name: "Monaco", size: 15))
        let html = "<p><b>One</b><i>Two</i><b><i>Three</i></b></p>"
        let doc = CrossPasteFFI.parseHtmlToRichText(html: html)
        let defaultColor = NSColor(argb: 0xFF11_1111)

        let attributed = RichTextAttributedAdapter.toAttributedString(
            document: doc,
            baseFont: monaco,
            defaultTextColor: defaultColor
        )
        let roundTripped = RichTextAttributedAdapter.fromAttributedString(
            attributed,
            defaultTextColor: defaultColor
        )
        XCTAssertEqual(roundTripped, doc)
        XCTAssertEqual(CrossPasteFFI.richTextToHtml(document: roundTripped), html)
    }

    @MainActor
    func testMultiParagraphAllBoldSelectionReportsBoldActiveAndUnboldsInSingleToggle() {
        let baseFont = NSFont.systemFont(ofSize: 15)
        let defaultColor = NSColor(argb: 0xFF00_0000)
        let doc = CrossPasteFFI.parseHtmlToRichText(html: "<p><b>One</b></p><p><b>Two</b></p>")

        let textView = NSTextView(frame: NSRect(x: 0, y: 0, width: 400, height: 200))
        textView.isRichText = true
        textView.textStorage?.setAttributedString(
            RichTextAttributedAdapter.toAttributedString(
                document: doc,
                baseFont: baseFont,
                defaultTextColor: defaultColor
            )
        )

        // Select all ("One\nTwo", 7 UTF-16 units) across the default-attributed paragraph separator.
        textView.setSelectedRange(NSRange(location: 0, length: 7))
        let state = RichTextAttributedAdapter.activeFormattingState(for: textView)
        XCTAssertTrue(state.bold)

        // One Cmd+B toggle must clear bold on both paragraphs.
        XCTAssertTrue(RichTextAttributedAdapter.toggleFormatting(.bold, in: textView, baseFont: baseFont))
        let updated = RichTextAttributedAdapter.fromAttributedString(
            textView.textStorage!,
            defaultTextColor: defaultColor
        )
        XCTAssertEqual(CrossPasteFFI.richTextToHtml(document: updated), "<p>One</p><p>Two</p>")

        // Selecting only the newline separator falls back to typingAttributes.
        textView.setSelectedRange(NSRange(location: 3, length: 1))
        textView.typingAttributes = [
            .font: RichTextAttributedAdapter.fontWithTraits(baseFont: baseFont, bold: true, italic: false),
        ]
        XCTAssertTrue(RichTextAttributedAdapter.activeFormattingState(for: textView).bold)
    }

    func testEditHistoryClearRedoPreventsAbandonedBranchFromReturning() {
        var history = EditHistoryStack(initial: "base")
        history.push("base old")
        XCTAssertEqual(history.undo(), "base")
        XCTAssertTrue(history.canRedo)

        // Simulating a new keystroke before the 300ms debounce commits clears the redo branch.
        history.clearRedo()
        XCTAssertFalse(history.canRedo)
        XCTAssertNil(history.redo())
    }

    @MainActor
    func testStaleSaveCompletionDoesNotCloseNewlyOpenedBubbleSession() async {
        let localeStore = LocaleStore()
        let controller = BubbleWindowController(localeStore: localeStore)
        let searchPanel = CrossPastePanel(contentRect: NSRect(x: 0, y: 0, width: 1200, height: 332))

        let saveStarted = DispatchSemaphore(value: 0)
        let allowSaveFinish = DispatchSemaphore(value: 0)
        let host = StaleSaveProbeHost(
            onSaveText: { pasteId in
                if pasteId == 1 {
                    saveStarted.signal()
                    allowSaveFinish.wait()
                }
                return .updated
            }
        )

        var editOutcomes: [Bool] = []
        controller.onEditOutcome = { editOutcomes.append($0) }

        controller.show(
            pasteId: 1,
            itemCenterX: 300,
            searchPanel: searchPanel,
            host: host,
            themeMode: .light,
            fontFamily: nil
        )

        // Kick off save for session A (pasteId = 1), which blocks on `allowSaveFinish`.
        var sessionACompletionCalled = false
        controller.store.saveText(pasteId: 1, text: "edited A", originalHash: "hash-1") { _ in
            sessionACompletionCalled = true
            controller.hide(restoreSearchFocus: true)
        }
        XCTAssertEqual(saveStarted.wait(timeout: .now() + .seconds(2)), .success)

        // Close A and open session B (pasteId = 2) before A's save returns.
        controller.hide(restoreSearchFocus: false)
        controller.show(
            pasteId: 2,
            itemCenterX: 500,
            searchPanel: searchPanel,
            host: host,
            themeMode: .light,
            fontFamily: nil
        )
        XCTAssertTrue(controller.isVisible)

        // Release A's stale save; serial ioQueue runs B's load next while generation guard drops A's callback.
        allowSaveFinish.signal()
        for _ in 0..<40 where controller.store.session?.pasteId != 2 {
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        try? await Task.sleep(nanoseconds: 50_000_000)

        XCTAssertFalse(sessionACompletionCalled)
        XCTAssertTrue(editOutcomes.isEmpty)
        XCTAssertTrue(controller.isVisible)
        XCTAssertEqual(controller.store.session?.pasteId, 2)

        controller.hide(restoreSearchFocus: false)
    }

    @MainActor
    func testReopeningSameItemBeforeSaveCompletesReadsCommittedVersionAndCanSave() async {
        let localeStore = LocaleStore()
        let controller = BubbleWindowController(localeStore: localeStore)
        let searchPanel = CrossPastePanel(contentRect: NSRect(x: 0, y: 0, width: 1200, height: 332))

        final class ProbeStorage: @unchecked Sendable {
            let lock = NSLock()
            var text = "v1"
            var hash = "hash-v1"
            var pausedFirstSave = false
        }
        let storage = ProbeStorage()
        let firstSaveEntered = DispatchSemaphore(value: 0)
        let allowFirstSaveCommit = DispatchSemaphore(value: 0)

        let host = StaleSaveProbeHost(
            onLoad: { pasteId in
                storage.lock.lock()
                let text = storage.text
                let hash = storage.hash
                storage.lock.unlock()
                return PasteEditSession(
                    pasteId: pasteId,
                    kind: .text,
                    originalContentHash: hash,
                    text: text,
                    richDocument: nil,
                    htmlBackgroundArgb: nil
                )
            },
            onSaveTextWithHash: { _, newText, originalHash in
                var shouldPause = false
                storage.lock.lock()
                if !storage.pausedFirstSave {
                    storage.pausedFirstSave = true
                    shouldPause = true
                }
                storage.lock.unlock()

                if shouldPause {
                    firstSaveEntered.signal()
                    allowFirstSaveCommit.wait()
                }

                storage.lock.lock()
                defer { storage.lock.unlock() }
                guard storage.hash == originalHash else {
                    return .conflict
                }
                storage.text = newText
                storage.hash = "hash-\(newText)"
                return .updated
            }
        )

        controller.show(
            pasteId: 1,
            itemCenterX: 300,
            searchPanel: searchPanel,
            host: host,
            themeMode: .light,
            fontFamily: nil
        )
        for _ in 0..<40 where controller.store.session?.originalContentHash != "hash-v1" {
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(controller.store.session?.text, "v1")

        // Start saving v2, then immediately close and reopen the same pasteId before v2 commits.
        controller.store.saveText(pasteId: 1, text: "v2", originalHash: "hash-v1") { _ in }
        XCTAssertEqual(firstSaveEntered.wait(timeout: .now() + .seconds(2)), .success)

        controller.hide(restoreSearchFocus: false)
        controller.show(
            pasteId: 1,
            itemCenterX: 300,
            searchPanel: searchPanel,
            host: host,
            themeMode: .light,
            fontFamily: nil
        )

        // Release v2 commit; serial ioQueue must load the committed v2 snapshot for the reopened session.
        allowFirstSaveCommit.signal()
        for _ in 0..<40 where controller.store.session == nil {
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(controller.store.session?.text, "v2")
        XCTAssertEqual(controller.store.session?.originalContentHash, "hash-v2")

        // Saving v3 from the reopened session succeeds instead of hitting a stale-hash conflict.
        let secondSaveDone = expectation(description: "reopened session save succeeds")
        var secondSaveResult = false
        controller.store.saveText(
            pasteId: 1,
            text: "v3",
            originalHash: controller.store.session?.originalContentHash ?? ""
        ) { saved in
            secondSaveResult = saved
            secondSaveDone.fulfill()
        }
        await fulfillment(of: [secondSaveDone], timeout: 2.0)
        XCTAssertTrue(secondSaveResult)

        controller.hide(restoreSearchFocus: false)
    }

    // MARK: - GUI-Free BubbleEditorStore Unit Tests

    @MainActor
    func testBubbleEditorStoreLoadErrorAndDetachResetWithoutWindow() async {
        let store = BubbleEditorStore()
        var outcomes: [Bool] = []
        store.onEditOutcome = { outcomes.append($0) }

        // Saving before any host is attached fails synchronously and notifies outcome.
        var noHostSaved: Bool?
        store.saveText(pasteId: 99, text: "hello", originalHash: "h") { noHostSaved = $0 }
        XCTAssertEqual(noHostSaved, false)
        XCTAssertEqual(outcomes, [false])

        // Load error populates `loadError` cleanly without a window.
        let failingHost = StaleSaveProbeHost(
            onLoadThrowing: { pasteId in
                throw CrossPasteError.PasteNotFound(pasteId: pasteId)
            },
            onSaveText: { _ in .updated }
        )
        store.open(pasteId: 42, host: failingHost)
        XCTAssertTrue(store.isOpen)
        XCTAssertEqual(store.pasteId, 42)
        XCTAssertTrue(store.isLoading)

        for _ in 0..<40 where store.isLoading {
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertFalse(store.isLoading)
        XCTAssertNil(store.session)
        XCTAssertEqual(store.loadError, "Paste item 42 was not found.")

        // Detach resets state and releases the host so subsequent saves fail cleanly.
        store.detach()
        XCTAssertFalse(store.isOpen)
        XCTAssertEqual(store.pasteId, 0)
        XCTAssertNil(store.loadError)

        var detachedSaved: Bool?
        store.saveRichText(
            pasteId: 42,
            document: RichTextDocument(paragraphs: []),
            originalHash: "h"
        ) { detachedSaved = $0 }
        XCTAssertEqual(detachedSaved, false)
        XCTAssertEqual(outcomes, [false, false])
    }

    @MainActor
    func testBubbleEditorStoreRichTextSaveReportsConflictAndSuccess() async {
        let store = BubbleEditorStore()
        var outcomes: [Bool] = []
        store.onEditOutcome = { outcomes.append($0) }

        final class OutcomeBox: @unchecked Sendable {
            private let lock = NSLock()
            private var value: PasteEditOutcome = .conflict

            func get() -> PasteEditOutcome {
                lock.withLock { value }
            }

            func set(_ next: PasteEditOutcome) {
                lock.withLock { value = next }
            }
        }
        let outcomeBox = OutcomeBox()

        let host = StaleSaveProbeHost(
            onSaveText: { _ in .updated },
            onSaveRichText: { _, _, _ in outcomeBox.get() }
        )

        store.open(pasteId: 7, host: host)
        for _ in 0..<40 where store.session == nil {
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(store.session?.pasteId, 7)

        let conflictDone = expectation(description: "conflict save returns false")
        var conflictResult: Bool?
        store.saveRichText(
            pasteId: 7,
            document: RichTextDocument(paragraphs: []),
            originalHash: "stale"
        ) { saved in
            conflictResult = saved
            conflictDone.fulfill()
        }
        await fulfillment(of: [conflictDone], timeout: 2.0)
        XCTAssertEqual(conflictResult, false)
        XCTAssertFalse(store.isSaving)

        outcomeBox.set(.updated)

        let successDone = expectation(description: "updated save returns true")
        var successResult: Bool?
        store.saveRichText(
            pasteId: 7,
            document: RichTextDocument(paragraphs: []),
            originalHash: "hash-7"
        ) { saved in
            successResult = saved
            successDone.fulfill()
        }
        await fulfillment(of: [successDone], timeout: 2.0)
        XCTAssertEqual(successResult, true)
        XCTAssertEqual(outcomes, [false, true])

        store.close()
        XCTAssertFalse(store.isOpen)
        XCTAssertNil(store.session)
    }

    @MainActor
    func testBubbleEditorStoreRejectsStaleSaveAfterCloseOrSessionSwitchWithoutStickingIsSaving() async {
        let store = BubbleEditorStore()
        var outcomes: [Bool] = []
        store.onEditOutcome = { outcomes.append($0) }

        final class WriteRecorder: @unchecked Sendable {
            private let lock = NSLock()
            private var savedIds: [Int64] = []

            func record(_ pasteId: Int64) {
                lock.withLock { savedIds.append(pasteId) }
            }

            func snapshot() -> [Int64] {
                lock.withLock { savedIds }
            }
        }
        let recorder = WriteRecorder()
        let host = StaleSaveProbeHost(
            onSaveText: { pasteId in
                recorder.record(pasteId)
                return .updated
            },
            onSaveRichText: { pasteId, _, _ in
                recorder.record(pasteId)
                return .updated
            }
        )

        // Open item A, load it, then close it.
        store.open(pasteId: 1, host: host)
        for _ in 0..<40 where store.session?.pasteId != 1 {
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        store.close()

        // Stale save for A after close must not hit the host or leave isSaving stuck.
        var closedSaveResult: Bool?
        store.saveText(pasteId: 1, text: "stale after close", originalHash: "hash-1") {
            closedSaveResult = $0
        }
        XCTAssertEqual(closedSaveResult, false)
        XCTAssertFalse(store.isSaving)
        XCTAssertTrue(outcomes.isEmpty)

        // Open item B and attempt a stale save captured for item A.
        store.open(pasteId: 2, host: host)
        for _ in 0..<40 where store.session?.pasteId != 2 {
            try? await Task.sleep(nanoseconds: 25_000_000)
        }

        var switchedTextResult: Bool?
        store.saveText(pasteId: 1, text: "stale while B open", originalHash: "hash-1") {
            switchedTextResult = $0
        }
        var switchedRichResult: Bool?
        store.saveRichText(
            pasteId: 1,
            document: RichTextDocument(paragraphs: []),
            originalHash: "hash-1"
        ) {
            switchedRichResult = $0
        }

        XCTAssertEqual(switchedTextResult, false)
        XCTAssertEqual(switchedRichResult, false)
        XCTAssertFalse(store.isSaving)
        XCTAssertTrue(outcomes.isEmpty)
        XCTAssertTrue(recorder.snapshot().isEmpty)

        // Saving the active item B still succeeds cleanly.
        let saveBDone = expectation(description: "active item B save succeeds")
        var saveBResult: Bool?
        store.saveText(pasteId: 2, text: "edited B", originalHash: "hash-2") { saved in
            saveBResult = saved
            saveBDone.fulfill()
        }
        await fulfillment(of: [saveBDone], timeout: 2.0)

        XCTAssertEqual(saveBResult, true)
        XCTAssertFalse(store.isSaving)
        XCTAssertEqual(outcomes, [true])
        XCTAssertEqual(recorder.snapshot(), [2])

        store.close()
    }
}

private final class StaleSaveProbeHost: AppHostProtocol, @unchecked Sendable {
    let onLoad: (@Sendable (Int64) throws -> PasteEditSession)?
    let onSaveTextWithHash: @Sendable (Int64, String, String) -> PasteEditOutcome
    let onSaveRichText: (@Sendable (Int64, RichTextDocument, String) -> PasteEditOutcome)?

    init(
        onLoad: (@Sendable (Int64) -> PasteEditSession)? = nil,
        onSaveText: @escaping @Sendable (Int64) -> PasteEditOutcome,
        onSaveRichText: (@Sendable (Int64, RichTextDocument, String) -> PasteEditOutcome)? = nil
    ) {
        self.onLoad = onLoad.map { fn in { @Sendable pasteId in fn(pasteId) } }
        self.onSaveTextWithHash = { pasteId, _, _ in onSaveText(pasteId) }
        self.onSaveRichText = onSaveRichText
    }

    init(
        onLoadThrowing: @escaping @Sendable (Int64) throws -> PasteEditSession,
        onSaveText: @escaping @Sendable (Int64) -> PasteEditOutcome
    ) {
        self.onLoad = onLoadThrowing
        self.onSaveTextWithHash = { pasteId, _, _ in onSaveText(pasteId) }
        self.onSaveRichText = nil
    }

    init(
        onLoad: (@Sendable (Int64) -> PasteEditSession)? = nil,
        onSaveTextWithHash: @escaping @Sendable (Int64, String, String) -> PasteEditOutcome
    ) {
        self.onLoad = onLoad.map { fn in { @Sendable pasteId in fn(pasteId) } }
        self.onSaveTextWithHash = onSaveTextWithHash
        self.onSaveRichText = nil
    }

    func loadPasteForEdit(pasteId: Int64) throws -> PasteEditSession {
        if let onLoad {
            return try onLoad(pasteId)
        }
        return PasteEditSession(
            pasteId: pasteId,
            kind: .text,
            originalContentHash: "hash-\(pasteId)",
            text: "text-\(pasteId)",
            richDocument: nil,
            htmlBackgroundArgb: nil
        )
    }

    func updatePasteTextContent(
        pasteId: Int64,
        text: String,
        originalContentHash: String
    ) throws -> PasteEditOutcome {
        onSaveTextWithHash(pasteId, text, originalContentHash)
    }

    func updatePasteRichTextContent(
        pasteId: Int64,
        document: RichTextDocument,
        originalContentHash: String
    ) throws -> PasteEditOutcome {
        onSaveRichText?(pasteId, document, originalContentHash) ?? .updated
    }

    func updatePasteColor(
        pasteId: Int64,
        newColorArgb: Int32,
        originalColorArgb: Int32
    ) throws -> PasteEditOutcome {
        .updated
    }

    func prepareRtfTempFile(pasteId: Int64) throws -> String {
        ""
    }

    func recordExtractedText(text: String) throws -> PasteWriteOutcome? {
        nil
    }

    func addDeviceManually(ip: String, port: UInt16) throws -> AddDeviceOutcome {
        throw NSError(domain: "StaleSaveProbeHost", code: 0)
    }
    func appInstanceId() -> String { "probe" }
    func appVersion() -> String { "3.0.0" }
    func isFirstLaunch() -> Bool { false }
    func blockNearbyDevice(appInstanceId: String) throws {}
    func cancelCut(pasteId: Int64) throws {}
    func copyPaste(pasteId: Int64, mode: PasteWriteMode, updateCreateTime: Bool) throws -> PasteWriteOutcome {
        PasteWriteOutcome(pasteId: pasteId, writtenToClipboard: true, readyToPaste: true)
    }
    func createTag(name: String, color: Int64) throws -> PasteTagViewModel {
        PasteTagViewModel(id: 1, name: name, color: color, sortOrder: 1)
    }
    func currentDevices() throws -> DevicesSnapshot { DevicesStore.defaultSnapshot() }
    func currentLocale() -> LocaleSnapshot {
        LocaleSnapshot(
            locale: "en",
            legacyCode: "en",
            displayName: "English",
            layoutDirection: .leftToRight,
            revision: 1
        )
    }
    func currentSettings() throws -> SettingsSnapshot { SettingsStore.defaultSnapshot() }
    func cutPaste(pasteId: Int64, undoDelayMs: Int64) throws -> PasteWriteOutcome {
        PasteWriteOutcome(pasteId: pasteId, writtenToClipboard: true, readyToPaste: true)
    }
    func deletePaste(pasteId: Int64) throws {}
    func deleteTag(tagId: Int64) throws {}
    func distinctPasteSources() throws -> [String] { [] }
    func formatRelativeTimes(timestampsMs: [Int64]) -> [RelativeTime] { [] }
    func getPasteDetail(pasteId: Int64) throws -> PasteDetailViewModel {
        throw CrossPasteError.PasteNotFound(pasteId: pasteId)
    }
    func getPasteTags(pasteId: Int64) throws -> [Int64] { [] }
    func ignoreVerifyDevice(appInstanceId: String) throws {}
    func isRunning() -> Bool { true }
    func listConnectedDevices() throws -> [ConnectedDeviceViewModel] { [] }
    func listTags() throws -> [PasteTagViewModel] { [] }
    func pairNearbyDevice(appInstanceId: String) throws {}
    func pairingQrStart() throws {}
    func pairingQrStop() throws {}
    func pairingV3Cancel(sessionId: String) throws -> Bool { false }
    func pairingV3CloseAcceptanceWindow() throws {}
    func pairingV3Dismiss(sessionId: String) throws -> Bool { false }
    func pairingV3OpenAcceptanceWindow() throws {}
    func pairingV3Recover(sessionId: String) throws -> PairingV3UiResult {
        throw NSError(domain: "StaleSaveProbeHost", code: 0)
    }
    func pairingV3Reject(sessionId: String) throws -> Bool { false }
    func pairingV3RenewAcceptanceWindow() throws {}
    func pairingV3Restart(sessionId: String, peerAppInstanceId: String) throws -> PairingV3UiResult {
        throw NSError(domain: "StaleSaveProbeHost", code: 0)
    }
    func pairingV3Start(peerAppInstanceId: String) throws -> PairingV3UiResult {
        throw NSError(domain: "StaleSaveProbeHost", code: 0)
    }
    func pairingV3SubmitPin(sessionId: String, pin: String) throws -> PairingV3UiResult {
        throw NSError(domain: "StaleSaveProbeHost", code: 0)
    }
    func pasteSelected(pasteId: Int64, mode: PasteWriteMode) throws -> PasteWriteOutcome {
        PasteWriteOutcome(pasteId: pasteId, writtenToClipboard: true, readyToPaste: true)
    }
    func queryHistoryPage(query: HistoryQuery) throws -> HistorySnapshot {
        HistorySnapshot(revision: 1, queryGeneration: query.generation, items: [], nextCursor: nil, hasMore: false)
    }
    func refreshAllDevices() throws {}
    func refreshDevice(appInstanceId: String) throws {}
    func refreshNearbyDevices() throws {}
    func removeDevice(appInstanceId: String) throws {}
    func renameTag(tagId: Int64, name: String) throws {}
    func reorderTags(orderedIds: [Int64]) throws {}
    func resolveSourceIconPath(source: String) throws -> String? { nil }
    func searchWindowHeight() -> UInt32 { 332 }
    func sendNotification(title: String, message: String?, messageType: NotificationMessageType, durationMs: UInt64?) throws {}
    func setLocale(locale: String) throws -> LocaleSnapshot { currentLocale() }
    func checkStorageMigrationPath(path: String) throws -> String? { nil }
    func clearUntaggedPastes() throws -> UInt64 { 0 }
    func exportPastes(request: ExportRequest, listener: TransferProgressListener?) throws -> ExportResult { .empty }
    func getStorageStatistics(taggedOnly: Bool) throws -> StorageStatisticsViewModel {
        StorageStatisticsViewModel(
            pasteCount: 0, pasteSizeBytes: 0, pasteSizeFormatted: "0 B",
            textCount: 0, textSizeBytes: 0, textSizeFormatted: "0 B",
            colorCount: 0, colorSizeBytes: 0, colorSizeFormatted: "0 B",
            urlCount: 0, urlSizeBytes: 0, urlSizeFormatted: "0 B",
            htmlCount: 0, htmlSizeBytes: 0, htmlSizeFormatted: "0 B",
            rtfCount: 0, rtfSizeBytes: 0, rtfSizeFormatted: "0 B",
            imageCount: 0, imageSizeBytes: 0, imageSizeFormatted: "0 B",
            fileCount: 0, fileSizeBytes: 0, fileSizeFormatted: "0 B"
        )
    }
    func importPastes(archivePath: String, listener: TransferProgressListener?) throws -> ImportResult {
        .completed(successCount: 0, totalCount: 0)
    }
    func migrateStorageAndShutdown(targetPath: String) throws {}
    func validateLargeFileDestination(path: String) throws -> String? { nil }
    func shutdown() {}
    func subscribeDevices(listener: DevicesListener) throws -> DevicesSubscriptionHandle {
        throw NSError(domain: "StaleSaveProbeHost", code: 0)
    }
    func subscribeHistory(initialQuery: HistoryQuery, listener: HistoryListener) throws -> SubscriptionHandle {
        throw NSError(domain: "StaleSaveProbeHost", code: 0)
    }
    func subscribeLocale(listener: LocaleListener) throws -> LocaleSubscriptionHandle {
        throw NSError(domain: "StaleSaveProbeHost", code: 0)
    }
    func subscribeNotifications(listener: NotificationListener) throws -> NotificationSubscriptionHandle {
        throw NSError(domain: "StaleSaveProbeHost", code: 0)
    }
    func loadSavedNotifications() throws -> NotificationCenterSnapshot {
        NotificationCenterSnapshot(revision: 1, loaded: true, entries: [], hasSavedNotifications: false)
    }
    func currentSavedNotifications() -> NotificationCenterSnapshot {
        NotificationCenterSnapshot(revision: 1, loaded: true, entries: [], hasSavedNotifications: false)
    }
    func saveNotification(titleKey: String, messageKey: String?, messageType: NotificationMessageType, onceKey: String?, messageArgs: [String]) throws -> Bool { false }
    func clearSavedNotifications() throws -> NotificationCenterSnapshot {
        NotificationCenterSnapshot(revision: 2, loaded: true, entries: [], hasSavedNotifications: false)
    }
    func subscribeSavedNotifications(listener: NotificationCenterListener) throws -> NotificationCenterSubscriptionHandle {
        throw NSError(domain: "StaleSaveProbeHost", code: 0)
    }
    func seedChangelogVersionIfNeeded() throws -> SettingsSnapshot { SettingsStore.defaultSnapshot() }
    func loadChangelogEntries() -> [ChangelogEntry] { [] }
    func pluginsDirectory() throws -> String { "/tmp/plugins" }
    func currentPlugins() throws -> PluginListSnapshot {
        PluginListSnapshot(revision: 1, pluginsDirectory: "/tmp/plugins", plugins: [])
    }
    func reloadPlugins() throws -> PluginListSnapshot {
        PluginListSnapshot(revision: 2, pluginsDirectory: "/tmp/plugins", plugins: [])
    }
    func setPluginEnabled(directoryPath: String, enabled: Bool, approval: PluginEnableApproval?) throws -> PluginListSnapshot {
        PluginListSnapshot(revision: 3, pluginsDirectory: "/tmp/plugins", plugins: [])
    }
    func subscribePlugins(listener: PluginsListener) throws -> PluginsSubscriptionHandle {
        throw NSError(domain: "StaleSaveProbeHost", code: 0)
    }
    func runPluginOnPaste(directoryPath: String, pasteId: Int64, actionId: String?) throws -> PluginRunResult {
        PluginRunResult(openedUrl: nil)
    }
    func openServicePluginSettings(directoryPath: String) throws {}
    func restartServicePlugin(directoryPath: String) throws -> PluginListSnapshot {
        PluginListSnapshot(revision: 1, pluginsDirectory: "", plugins: [])
    }
    func consumeDroppedContent(payload: DroppedPastePayload) throws -> Int64? { nil }
    func subscribeSettings(listener: SettingsListener) throws -> SettingsSubscriptionHandle {
        throw NSError(domain: "StaleSaveProbeHost", code: 0)
    }
    func currentNetworkInterfaces() throws -> NetworkInterfacesSnapshot {
        NetworkInterfacesSnapshot(revision: 1, interfaces: [])
    }
    func subscribeNetworkInterfaces(listener: NetworkInterfacesListener) throws -> NetworkInterfacesSubscriptionHandle {
        throw NSError(domain: "StaleSaveProbeHost", code: 0)
    }
    func currentSyncProgress() throws -> SyncProgressSnapshot {
        SyncProgressSnapshot(revision: 1, items: [])
    }
    func subscribeSyncProgress(listener: SyncProgressListener) throws -> SyncProgressSubscriptionHandle {
        throw NSError(domain: "StaleSaveProbeHost", code: 0)
    }
    func notifyNetworkChanged() throws {}
    func notifySystemWake() throws {}
    func supportedLocales() -> [LocaleInfo] { [] }
    func syncPasteToDevice(pasteId: Int64, targetAppInstanceId: String) throws {}
    func syncStatus() -> SyncStatus { .running(port: 12345) }
    func toVerifyDevice(appInstanceId: String) throws {}
    func togglePasteTag(pasteId: Int64, tagId: Int64) throws -> [Int64] { [] }
    func translate(key: String, args: [TextArg]) -> String { key }
    func unblockDevice(appInstanceId: String) throws -> Bool { false }
    func updateDeviceAllowReceive(appInstanceId: String, allowReceive: Bool) throws {}
    func updateDeviceAllowSend(appInstanceId: String, allowSend: Bool) throws {}
    func updateDeviceNoteName(appInstanceId: String, noteName: String) throws {}
    func updatePasteTitle(pasteId: Int64, title: String) throws {}
    func updateSettings(patch: SettingsPatch) throws -> SettingsSnapshot { SettingsStore.defaultSnapshot() }
    func updateTagColor(tagId: Int64, color: Int64) throws {}
    func shortcutKeyCatalog() -> [ShortcutKeyViewModel] { CrossPasteFFI.shortcutKeyCatalog() }
    func currentShortcuts() throws -> ShortcutsSnapshot { CrossPasteFFI.defaultShortcutsSnapshot() }
    func updateShortcut(action: ShortcutAction, keyCodes: [Int32]) throws -> ShortcutUpdateResult {
        .updated(snapshot: CrossPasteFFI.defaultShortcutsSnapshot())
    }
    func subscribeShortcuts(listener: ShortcutsListener) throws -> ShortcutsSubscriptionHandle {
        throw NSError(domain: "StaleSaveProbeHost", code: 0)
    }
    func prepareShortcutPaste(kind: ShortcutPasteKind) throws -> PasteWriteOutcome? { nil }
}
