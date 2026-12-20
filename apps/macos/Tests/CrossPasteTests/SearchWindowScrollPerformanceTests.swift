import AppKit
import Combine
@testable import CrossPasteCore
import CrossPasteFFI
import SwiftUI
import XCTest

final class SearchWindowScrollPerformanceTests: XCTestCase {
    private func makeCards(count: Int) -> [PasteCardViewModel] {
        (0 ..< count).map { idx in
            PasteCardViewModel(
                id: Int64(idx + 1),
                createdAtMs: 1_700_000_000_000 - Int64(idx) * 1_000,
                kind: .text,
                preview: "Clipboard preview item \(idx + 1)",
                title: "Item \(idx + 1)",
                sourceApp: "Notes",
                sourceIconPath: nil,
                thumbnailPath: nil,
                colorArgb: nil,
                fileCount: nil,
                charCount: 24,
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
                sizeBytes: 24,
                favorite: false,
                isRemote: false,
                isLoading: false
            )
        }
    }

    private func findHorizontalScrollView(in root: NSView) -> NSScrollView? {
        if let scrollView = root as? NSScrollView,
           let doc = scrollView.documentView,
           doc.bounds.width > scrollView.contentView.bounds.width + 1
        {
            return scrollView
        }
        for subview in root.subviews {
            if let found = findHorizontalScrollView(in: subview) {
                return found
            }
        }
        return nil
    }

    @MainActor
    func testHistoryPanelViewDoesNotReevaluateBodyDuringHorizontalScroll() throws {
        _ = NSApplication.shared
        let store = HistoryStore(pageSize: 50)
        let cards = makeCards(count: 30)
        store.applySnapshot(
            HistorySnapshot(
                revision: 1,
                queryGeneration: store.currentGeneration,
                items: cards,
                nextCursor: nil,
                hasMore: false
            )
        )

        var bodyEvalCount = 0
        var cardCenterXResolver: (@MainActor (Int64) -> CGFloat?)?
        let panelWidth: CGFloat = 1200
        let panelHeight = SearchWindowMetrics.defaultHeight

        let rootView = HistoryPanelView(
            store: store,
            focusToken: 1,
            onSelectPaste: { _, _ in },
            onClose: {},
            onRegisterCardCenterXResolver: { resolver in
                cardCenterXResolver = resolver
            },
            onBodyEvaluated: {
                bodyEvalCount += 1
            }
        )

        let hostingView = NSHostingView(rootView: rootView)
        hostingView.frame = NSRect(x: 0, y: 0, width: panelWidth, height: panelHeight)
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: panelWidth, height: panelHeight),
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        window.contentView = hostingView
        window.orderFrontRegardless()
        defer { window.orderOut(nil) }

        window.layoutIfNeeded()
        hostingView.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.08))

        let scrollView = try XCTUnwrap(findHorizontalScrollView(in: hostingView))
        let clipView = scrollView.contentView
        let baselineBodyEvals = bodyEvalCount
        XCTAssertGreaterThan(baselineBodyEvals, 0)

        // Simulate 20 consecutive horizontal scroll frames across ~2000 pt.
        for step in 1 ... 20 {
            let nextX = CGFloat(step) * 100
            clipView.scroll(to: NSPoint(x: nextX, y: clipView.bounds.origin.y))
            scrollView.reflectScrolledClipView(clipView)
            NotificationCenter.default.post(name: NSScrollView.didLiveScrollNotification, object: scrollView)
            RunLoop.main.run(until: Date().addingTimeInterval(0.005))
        }

        XCTAssertEqual(
            bodyEvalCount,
            baselineBodyEvals,
            "Scrolling the horizontal card strip must not re-evaluate HistoryPanelView.body"
        )

        // On-demand cardCenterX resolver still reports exact live coordinates after scrolling.
        let metrics = SearchWindowMetrics(searchWindowHeight: panelHeight)
        let stride = metrics.cardSize + SearchWindowMetrics.padding
        let expectedCard10CenterX = SearchWindowMetrics.padding + 10 * stride + metrics.cardSize / 2.0 - clipView.bounds.origin.x
        let resolvedCenterX = try XCTUnwrap(cardCenterXResolver?(cards[10].id))
        XCTAssertEqual(resolvedCenterX, expectedCard10CenterX, accuracy: 1.0)
    }

    @MainActor
    func testToStartVisibilityStateOnlyPublishesWhenCrossingThreeViewportThreshold() {
        let state = ToStartVisibilityState()
        let metrics = SearchWindowMetrics(searchWindowHeight: SearchWindowMetrics.defaultHeight)
        let slotWidth = metrics.cardSize + SearchWindowMetrics.padding // 268 pt
        let viewportWidth: CGFloat = 1200 // visibleCount = 4 -> threshold = 12 cards (3216 pt)
        let contentWidth: CGFloat = slotWidth * 30 + SearchWindowMetrics.padding

        state.updateCardMetrics(cardSize: metrics.cardSize, spacing: SearchWindowMetrics.padding, isRightToLeft: false)

        var publishCount = 0
        let cancellable = state.objectWillChange.sink { _ in
            publishCount += 1
        }
        defer { cancellable.cancel() }

        // Scroll incrementally across the first 11 cards: button stays hidden with ZERO publications.
        for step in 0 ..< 12 {
            state.updateScrollMetrics(
                contentOffsetX: CGFloat(step) * slotWidth,
                viewportWidth: viewportWidth,
                contentWidth: contentWidth
            )
            XCTAssertFalse(state.isVisible)
        }
        XCTAssertEqual(publishCount, 0)

        // Crossing card 12 flips `isVisible` to true once.
        state.updateScrollMetrics(
            contentOffsetX: 12 * slotWidth,
            viewportWidth: viewportWidth,
            contentWidth: contentWidth
        )
        XCTAssertTrue(state.isVisible)
        XCTAssertEqual(publishCount, 1)

        // Scrolling further right does not publish again.
        state.updateScrollMetrics(
            contentOffsetX: 18 * slotWidth,
            viewportWidth: viewportWidth,
            contentWidth: contentWidth
        )
        XCTAssertTrue(state.isVisible)
        XCTAssertEqual(publishCount, 1)

        // Scrolling back near start hides once.
        state.updateScrollMetrics(
            contentOffsetX: 2 * slotWidth,
            viewportWidth: viewportWidth,
            contentWidth: contentWidth
        )
        XCTAssertFalse(state.isVisible)
        XCTAssertEqual(publishCount, 2)

        // Verify RTL distance from start (`maxOffset - contentOffsetX`).
        state.updateCardMetrics(cardSize: metrics.cardSize, spacing: SearchWindowMetrics.padding, isRightToLeft: true)
        let maxOffset = contentWidth - viewportWidth
        state.updateScrollMetrics(contentOffsetX: maxOffset, viewportWidth: viewportWidth, contentWidth: contentWidth)
        XCTAssertFalse(state.isVisible)
        state.updateScrollMetrics(
            contentOffsetX: maxOffset - 12 * slotWidth,
            viewportWidth: viewportWidth,
            contentWidth: contentWidth
        )
        XCTAssertTrue(state.isVisible)
    }

    @MainActor
    func testHorizontalScrollControllerCardCenterXMatchesLTRAndRTL() {
        let controller = HorizontalScrollController()
        let metrics = SearchWindowMetrics(searchWindowHeight: SearchWindowMetrics.defaultHeight)
        let spacing = SearchWindowMetrics.padding
        let stride = metrics.cardSize + spacing

        controller.updateMetrics(contentOffsetX: 200, viewportWidth: 1200, contentWidth: 3000)

        let ltrCenter = controller.cardCenterX(
            at: 2,
            cardSize: metrics.cardSize,
            spacing: spacing,
            isRightToLeft: false
        )
        XCTAssertEqual(ltrCenter ?? -1, spacing + 2 * stride + metrics.cardSize / 2.0 - 200, accuracy: 0.5)

        let rtlCenter = controller.cardCenterX(
            at: 0,
            cardSize: metrics.cardSize,
            spacing: spacing,
            isRightToLeft: true
        )
        let expectedRtl = 3000 - (spacing + metrics.cardSize / 2.0) - 200
        XCTAssertEqual(rtlCenter ?? -1, expectedRtl, accuracy: 0.5)
    }

    func testHorizontalWheelScrollTranslatorLocksTrackpadAxisAndSmoothsDiscreteWheel() {
        var translator = HorizontalWheelScrollTranslator()

        // 1) Discrete vertical mouse wheel -> smooth scroll (or immediate under Reduce Motion).
        XCTAssertEqual(
            translator.decide(
                deltaX: 0,
                deltaY: -2,
                hasPreciseDeltas: false,
                phase: [],
                momentumPhase: [],
                reduceMotion: false
            ),
            .scrollSmoothly(deltaX: 80)
        )
        XCTAssertEqual(
            translator.decide(
                deltaX: 0,
                deltaY: -2,
                hasPreciseDeltas: false,
                phase: [],
                momentumPhase: [],
                reduceMotion: true
            ),
            .scrollImmediately(deltaX: 80)
        )

        // 2) Predominantly vertical trackpad two-finger swipe with horizontal finger drift stays
        // locked to vertical-to-horizontal across .changed and .momentumPhase.
        XCTAssertEqual(
            translator.decide(
                deltaX: 1.5,
                deltaY: -12,
                hasPreciseDeltas: true,
                phase: .began,
                momentumPhase: [],
                reduceMotion: false
            ),
            .scrollImmediately(deltaX: 12)
        )
        // Even if mid-gesture horizontal jitter grows, the locked vertical gesture stays smooth.
        XCTAssertEqual(
            translator.decide(
                deltaX: 6.0,
                deltaY: -5.0,
                hasPreciseDeltas: true,
                phase: .changed,
                momentumPhase: [],
                reduceMotion: false
            ),
            .scrollImmediately(deltaX: 5)
        )
        // Momentum phase continues translating until ended.
        XCTAssertEqual(
            translator.decide(
                deltaX: 0.5,
                deltaY: -4.0,
                hasPreciseDeltas: true,
                phase: [],
                momentumPhase: .changed,
                reduceMotion: false
            ),
            .scrollImmediately(deltaX: 4)
        )
        XCTAssertEqual(
            translator.decide(
                deltaX: 0,
                deltaY: 0,
                hasPreciseDeltas: true,
                phase: [],
                momentumPhase: .ended,
                reduceMotion: false
            ),
            .scrollImmediately(deltaX: 0)
        )

        // 3) Next gesture starting horizontally locks to native NSScrollView pass-through.
        XCTAssertEqual(
            translator.decide(
                deltaX: -14,
                deltaY: 3,
                hasPreciseDeltas: true,
                phase: .began,
                momentumPhase: [],
                reduceMotion: false
            ),
            .passThrough
        )
        XCTAssertEqual(
            translator.decide(
                deltaX: -2,
                deltaY: 8,
                hasPreciseDeltas: true,
                phase: .changed,
                momentumPhase: [],
                reduceMotion: false
            ),
            .passThrough
        )
    }

    @MainActor
    func testFileIconCacheAsyncLoadPopulatesCacheAndPlaceholderDoesNotBlock() async throws {
        let cache = FileIconCache()
        let path = "/System"
        XCTAssertNil(cache.cachedIcon(forPath: path, pointSize: 64))

        let placeholder = cache.placeholderIcon(forPath: path, pointSize: 64)
        XCTAssertEqual(placeholder.size, NSSize(width: 64, height: 64))
        // Placeholder must not populate the exact per-path icon cache.
        XCTAssertNil(cache.cachedIcon(forPath: path, pointSize: 64))

        let expectation = expectation(description: "async file icon load")
        cache.loadIcon(forPath: path, pointSize: 64) { resolved in
            XCTAssertEqual(resolved.size, NSSize(width: 64, height: 64))
            expectation.fulfill()
        }
        await fulfillment(of: [expectation], timeout: 2.0)

        XCTAssertNotNil(cache.cachedIcon(forPath: path, pointSize: 64))
    }

    @MainActor
    func testRichTextPreviewCacheExposesPreconvertedSwiftUIAttributedString() async throws {
        let cache = RichTextPreviewCache()
        let key = "test-html-swiftui-cache-key"
        XCTAssertNil(cache.cachedAttributedString(key: key))

        let expectation = expectation(description: "rich text html cache")
        cache.loadAttributedString(
            cacheKey: key,
            html: "<p><b>Bold</b> preview</p>",
            rtf: nil,
            fontSize: 14,
            fontFamily: nil,
            defaultTextColorArgb: Int32(bitPattern: 0xFF11_1111)
        ) { nsAttr in
            XCTAssertNotNil(nsAttr)
            expectation.fulfill()
        }
        await fulfillment(of: [expectation], timeout: 2.0)

        let swiftUIAttr = try XCTUnwrap(cache.cachedAttributedString(key: key))
        XCTAssertEqual(String(swiftUIAttr.characters), "Bold preview")
    }

    @MainActor
    func testRichTextCardUpdatesTextColorWhenSwitchingToAlreadyCachedDarkTheme() async throws {
        _ = NSApplication.shared
        final class ThemeBox: ObservableObject {
            @Published var theme: CrossPasteTheme = .light
        }
        struct ThemeSwitchHostView: View {
            @ObservedObject var box: ThemeBox
            let card: PasteCardViewModel
            let metrics: SearchWindowMetrics

            var body: some View {
                PasteCardRowView(
                    card: card,
                    index: 0,
                    metrics: metrics,
                    isSelected: false,
                    showTop9: false,
                    relativeTime: "now",
                    onDoubleTap: {},
                    onCopy: {},
                    onPaste: { _ in },
                    onOpenDetail: {},
                    onToggleTag: { _ in },
                    onDelete: {}
                )
                .environment(\.crossPasteTheme, box.theme)
                .environment(\.colorScheme, box.theme.colorScheme)
            }
        }

        let metrics = SearchWindowMetrics(searchWindowHeight: SearchWindowMetrics.defaultHeight)
        let cardId: Int64 = 910_101
        let html = "<p><b>████████████████████</b></p><p><b>████████████████████</b></p>"
        let card = PasteCardViewModel(
            id: cardId,
            createdAtMs: 1_700_000_000_000,
            kind: .html,
            preview: "████████████████████",
            title: "HTML",
            sourceApp: "Notes",
            sourceIconPath: nil,
            thumbnailPath: nil,
            colorArgb: nil,
            fileCount: nil,
            charCount: 40,
            urlTitle: nil,
            urlRaw: nil,
            primaryFileName: nil,
            primaryFilePath: nil,
            externalFolderName: nil,
            isRefFiles: false,
            imageWidth: nil,
            imageHeight: nil,
            richBackgroundArgb: nil,
            richPreviewHtml: html,
            richPreviewRtf: nil,
            sizeBytes: Int64(html.utf8.count),
            favorite: false,
            isRemote: false,
            isLoading: false
        )

        // Pre-populate RichTextPreviewCache.shared with the Dark theme entry so switching from
        // Light -> Dark hits the synchronous cache fast path while the view still holds Light @State.
        let darkColors = CardColorAccessibility.resolveRichTextColors(richBackgroundArgb: nil, theme: .dark)
        let darkTextArgb = Int32(bitPattern: darkColors.textArgb)
        let darkKey = "\(card.id)-\(card.sizeBytes)-\(darkTextArgb)-d-"
        let darkCached = expectation(description: "cache dark html preview")
        RichTextPreviewCache.shared.loadAttributedString(
            cacheKey: darkKey,
            html: html,
            rtf: nil,
            fontSize: 14,
            fontFamily: nil,
            defaultTextColorArgb: darkTextArgb
        ) { _ in
            darkCached.fulfill()
        }
        await fulfillment(of: [darkCached], timeout: 2.0)
        XCTAssertNotNil(RichTextPreviewCache.shared.cachedAttributedString(key: darkKey))

        let box = ThemeBox()
        let frame = NSRect(x: 0, y: 0, width: metrics.cardSize, height: metrics.cardSize)
        let hostingView = NSHostingView(rootView: ThemeSwitchHostView(box: box, card: card, metrics: metrics))
        hostingView.frame = frame
        let window = NSWindow(contentRect: frame, styleMask: [.borderless], backing: .buffered, defer: false)
        window.contentView = hostingView
        window.orderFrontRegardless()
        defer { window.orderOut(nil) }

        // Allow Light-mode async preview to load into @State.
        window.layoutIfNeeded()
        hostingView.layoutSubtreeIfNeeded()
        try await Task.sleep(for: .milliseconds(150))

        // Switch the live card to Dark theme (already cached) without destroying SwiftUI @State.
        box.theme = .dark
        window.appearance = NSAppearance(named: .darkAqua)
        window.layoutIfNeeded()
        hostingView.layoutSubtreeIfNeeded()
        try await Task.sleep(for: .milliseconds(100))

        let rep = try XCTUnwrap(hostingView.bitmapImageRepForCachingDisplay(in: hostingView.bounds))
        hostingView.cacheDisplay(in: hostingView.bounds, to: rep)

        // Convert the content-body sample rect from view points into bitmap pixels so 2x/3x Retina
        // displays sample strictly below the 60 pt header (`metrics.cardTitleHeight * scaleY`).
        let scaleX = CGFloat(rep.pixelsWide) / max(1, hostingView.bounds.width)
        let scaleY = CGFloat(rep.pixelsHigh) / max(1, hostingView.bounds.height)
        let startY = Int(((metrics.cardTitleHeight + 8) * scaleY).rounded(.up))
        let endY = min(rep.pixelsHigh, Int(((metrics.cardTitleHeight + 68) * scaleY).rounded(.down)))
        let startX = Int((12 * scaleX).rounded(.up))
        let endX = min(rep.pixelsWide, Int((180 * scaleX).rounded(.down)))
        XCTAssertLessThan(startY, endY)
        XCTAssertLessThan(startX, endX)

        var brightTextPixels = 0
        for y in startY ..< endY {
            for x in startX ..< endX {
                if let color = rep.colorAt(x: x, y: y)?.usingColorSpace(.sRGB),
                   color.redComponent > 0.7 && color.greenComponent > 0.7 && color.blueComponent > 0.7
                {
                    brightTextPixels += 1
                }
            }
        }
        XCTAssertGreaterThan(
            brightTextPixels,
            20,
            "Switching an already-loaded rich-text card to a cached dark theme must render light text, not stale dark text"
        )
    }

    @MainActor
    func testLongCardTitleRemainsClickableForRenameAcrossFullVisibleWidth() throws {
        _ = NSApplication.shared
        let metrics = SearchWindowMetrics(searchWindowHeight: SearchWindowMetrics.defaultHeight)
        let longTitle = "Very Long Clipboard Title Beyond Half Width"
        let card = PasteCardViewModel(
            id: 920_202,
            createdAtMs: 1_700_000_000_000,
            kind: .text,
            preview: "Body",
            title: longTitle,
            sourceApp: nil,
            sourceIconPath: nil,
            thumbnailPath: nil,
            colorArgb: nil,
            fileCount: nil,
            charCount: 4,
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
            sizeBytes: 4,
            favorite: false,
            isRemote: false,
            isLoading: false
        )

        var titleEditCount = 0
        var doubleTapCount = 0
        let frame = NSRect(x: 0, y: 0, width: metrics.cardSize, height: metrics.cardSize)
        let window = NSWindow(contentRect: frame, styleMask: [.borderless], backing: .buffered, defer: false)
        let hostingView = NSHostingView(
            rootView: PasteCardRowView(
                card: card,
                index: 0,
                metrics: metrics,
                isSelected: false,
                showTop9: false,
                relativeTime: "now",
                onDoubleTap: { doubleTapCount += 1 },
                onCopy: {},
                onPaste: { _ in },
                onOpenDetail: {},
                onBeginTitleEdit: { titleEditCount += 1 },
                onToggleTag: { _ in },
                onDelete: {}
            )
        )
        hostingView.frame = frame
        window.contentView = hostingView
        window.orderFrontRegardless()
        defer { window.orderOut(nil) }

        window.layoutIfNeeded()
        hostingView.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.05))

        func sendClick(at point: NSPoint, clickCount: Int, timestamp: TimeInterval) throws {
            let down = try XCTUnwrap(
                NSEvent.mouseEvent(
                    with: .leftMouseDown,
                    location: point,
                    modifierFlags: [],
                    timestamp: timestamp,
                    windowNumber: window.windowNumber,
                    context: nil,
                    eventNumber: 1,
                    clickCount: clickCount,
                    pressure: 1.0
                )
            )
            let up = try XCTUnwrap(
                NSEvent.mouseEvent(
                    with: .leftMouseUp,
                    location: point,
                    modifierFlags: [],
                    timestamp: timestamp + 0.01,
                    windowNumber: window.windowNumber,
                    context: nil,
                    eventNumber: 2,
                    clickCount: clickCount,
                    pressure: 0.0
                )
            )
            window.sendEvent(down)
            window.sendEvent(up)
            RunLoop.main.run(until: Date().addingTimeInterval(0.02))
        }

        // Default 252 pt card with 64 pt default icon leaves ~172 pt title width (x = 16..188).
        // Clicking x = 165 (beyond the old 55% cap at x = 154.6) must start inline rename.
        let tailTitlePoint = NSPoint(x: 165, y: metrics.cardSize - 20)
        let t0 = ProcessInfo.processInfo.systemUptime
        try sendClick(at: tailTitlePoint, clickCount: 1, timestamp: t0)
        XCTAssertEqual(titleEditCount, 1, "Clicking visible tail of long title at x=165 must start rename")
        XCTAssertEqual(doubleTapCount, 0)

        // Double-clicking the same visible tail of the title must not trigger quick paste.
        try sendClick(at: tailTitlePoint, clickCount: 1, timestamp: t0 + 0.8)
        try sendClick(at: tailTitlePoint, clickCount: 2, timestamp: t0 + 0.9)
        XCTAssertEqual(doubleTapCount, 0, "Double-clicking visible tail of long title must not trigger quick paste")
    }
}
