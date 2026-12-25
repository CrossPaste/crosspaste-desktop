import AppKit
import CrossPasteCore
import CrossPasteFFI
import Foundation
import SwiftUI
import XCTest

final class PasteCardInteractionAndDragTests: XCTestCase {
    @MainActor
    func testPasteCardSingleClickSelectsImmediatelyAndSeparateClicksDoNotPaste() {
        let metrics = SearchWindowMetrics(searchWindowHeight: SearchWindowMetrics.defaultHeight)
        let card = makeTestCard(id: 901, preview: "Hello world")

        var selectCount = 0
        var doubleTapCount = 0
        var titleEditCount = 0

        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: metrics.cardSize, height: metrics.cardSize),
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        let hostingView = NSHostingView(
            rootView: PasteCardRowView(
                card: card,
                index: 0,
                metrics: metrics,
                isSelected: false,
                showTop9: false,
                relativeTime: "now",
                tags: [],
                onSelect: { selectCount += 1 },
                onDoubleTap: { doubleTapCount += 1 },
                onCopy: {},
                onPaste: { _ in },
                onOpenDetail: {},
                onBeginTitleEdit: { titleEditCount += 1 },
                onToggleTag: { _ in },
                onDelete: {}
            )
        )
        hostingView.frame = NSRect(origin: .zero, size: NSSize(width: metrics.cardSize, height: metrics.cardSize))
        window.contentView = hostingView
        window.orderFrontRegardless()
        defer { window.orderOut(nil) }
        window.layoutIfNeeded()
        hostingView.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.05))

        func sendClick(at point: NSPoint, clickCount: Int, timestamp: TimeInterval, viaApp: Bool = false) {
            guard let down = NSEvent.mouseEvent(
                with: .leftMouseDown,
                location: point,
                modifierFlags: [],
                timestamp: timestamp,
                windowNumber: window.windowNumber,
                context: nil,
                eventNumber: 1,
                clickCount: clickCount,
                pressure: 1.0
            ),
            let up = NSEvent.mouseEvent(
                with: .leftMouseUp,
                location: point,
                modifierFlags: [],
                timestamp: timestamp + 0.01,
                windowNumber: window.windowNumber,
                context: nil,
                eventNumber: 2,
                clickCount: clickCount,
                pressure: 0.0
            ) else {
                XCTFail("Failed to construct mouse events")
                return
            }
            if viaApp {
                NSApp.sendEvent(down)
                NSApp.sendEvent(up)
            } else {
                window.sendEvent(down)
                window.sendEvent(up)
            }
            RunLoop.main.run(until: Date().addingTimeInterval(0.02))
        }

        // 1) First click selects immediately without waiting for double-click timeout.
        let t0 = ProcessInfo.processInfo.systemUptime
        sendClick(at: NSPoint(x: 40, y: 40), clickCount: 1, timestamp: t0)
        XCTAssertEqual(selectCount, 1, "Single click should select immediately")
        XCTAssertEqual(doubleTapCount, 0)

        // 2) Second independent click (clickCount == 1, 172 pt away, 0.4 s later) must NOT trigger paste.
        sendClick(at: NSPoint(x: 212, y: 40), clickCount: 1, timestamp: t0 + 0.4)
        XCTAssertEqual(selectCount, 2, "Second independent click should only select")
        XCTAssertEqual(doubleTapCount, 0, "Separate single clicks must not trigger double-click paste")

        // 3) Two independent single clicks (clickCount == 1) via NSApp even at the same point must NOT paste.
        let t1 = t0 + 1.2
        sendClick(at: NSPoint(x: 120, y: 60), clickCount: 1, timestamp: t1, viaApp: true)
        sendClick(at: NSPoint(x: 120, y: 60), clickCount: 1, timestamp: t1 + 0.1, viaApp: true)
        XCTAssertEqual(doubleTapCount, 0, "Two clickCount == 1 events must not trigger paste")

        // 4) True in-place double-click (clickCount 1 -> 2) triggers paste once; triple-click does not repeat.
        let t2 = t1 + 0.8
        sendClick(at: NSPoint(x: 120, y: 60), clickCount: 1, timestamp: t2, viaApp: true)
        sendClick(at: NSPoint(x: 120, y: 60), clickCount: 2, timestamp: t2 + 0.1, viaApp: true)
        sendClick(at: NSPoint(x: 120, y: 60), clickCount: 3, timestamp: t2 + 0.2, viaApp: true)
        XCTAssertEqual(doubleTapCount, 1, "In-place double-click should trigger paste exactly once")

        // 5) Slow double-click near NSEvent.doubleClickInterval where mouseUp gap exceeds the
        // interval (e.g. down gap 460ms, second press held 105ms -> up gap 545ms) still pastes.
        let t3 = t2 + 1.0
        let downGap = max(0.05, NSEvent.doubleClickInterval - 0.04)
        func sendTimedClick(at point: NSPoint, clickCount: Int, downTime: TimeInterval, holdDuration: TimeInterval) {
            guard let down = NSEvent.mouseEvent(
                with: .leftMouseDown,
                location: point,
                modifierFlags: [],
                timestamp: downTime,
                windowNumber: window.windowNumber,
                context: nil,
                eventNumber: 10,
                clickCount: clickCount,
                pressure: 1.0
            ),
            let up = NSEvent.mouseEvent(
                with: .leftMouseUp,
                location: point,
                modifierFlags: [],
                timestamp: downTime + holdDuration,
                windowNumber: window.windowNumber,
                context: nil,
                eventNumber: 11,
                clickCount: clickCount,
                pressure: 0.0
            ) else {
                XCTFail("Failed to construct timed mouse events")
                return
            }
            window.sendEvent(down)
            window.sendEvent(up)
            RunLoop.main.run(until: Date().addingTimeInterval(0.02))
        }
        sendTimedClick(at: NSPoint(x: 120, y: 60), clickCount: 1, downTime: t3, holdDuration: 0.02)
        sendTimedClick(at: NSPoint(x: 120, y: 60), clickCount: 2, downTime: t3 + downGap, holdDuration: 0.105)
        XCTAssertEqual(doubleTapCount, 2, "Valid AppKit double-click whose mouseUp exceeds doubleClickInterval must still paste")

        // 6) Clicking the title text starts inline title editing without triggering paste.
        sendClick(
            at: NSPoint(x: 40, y: metrics.cardSize - 20),
            clickCount: 1,
            timestamp: t3 + 1.2,
            viaApp: true
        )
        XCTAssertEqual(titleEditCount, 1, "Clicking title should begin inline title edit")
        XCTAssertEqual(doubleTapCount, 2)
    }

    @MainActor
    func testCardInteractionNSViewSelectsOnMouseDownAndRejectsStaleGapDoubleClick() {
        let view = CardInteractionNSView(frame: NSRect(x: 0, y: 0, width: 200, height: 200))
        var selectCount = 0
        var doubleTapCount = 0
        view.onSelect = { selectCount += 1 }
        view.onDoubleTap = { doubleTapCount += 1 }

        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 200, height: 200),
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        window.contentView = view

        func makeEvent(_ type: NSEvent.EventType, clickCount: Int, timestamp: TimeInterval) -> NSEvent {
            NSEvent.mouseEvent(
                with: type,
                location: NSPoint(x: 100, y: 100),
                modifierFlags: [],
                timestamp: timestamp,
                windowNumber: window.windowNumber,
                context: nil,
                eventNumber: 1,
                clickCount: clickCount,
                pressure: type == .leftMouseDown ? 1.0 : 0.0
            )!
        }

        // Pressing mouseDown immediately selects (before mouseUp arrives).
        view.mouseDown(with: makeEvent(.leftMouseDown, clickCount: 1, timestamp: 10.0))
        XCTAssertEqual(selectCount, 1, "Selection must happen immediately on mouseDown")
        view.mouseUp(with: makeEvent(.leftMouseUp, clickCount: 1, timestamp: 10.02))
        XCTAssertEqual(doubleTapCount, 0)

        // 10 seconds later, a stray clickCount == 2 (e.g. first click landed in gap) must NOT paste.
        view.mouseDown(with: makeEvent(.leftMouseDown, clickCount: 2, timestamp: 20.15))
        view.mouseUp(with: makeEvent(.leftMouseUp, clickCount: 2, timestamp: 20.17))
        XCTAssertEqual(doubleTapCount, 0, "Stale first-click timestamp must not pair with a later clickCount == 2")
    }

    @MainActor
    func testCardDragProviderNativeDraggingItemsDeliversFullTextOnSlowLoadAndOmitsTruncatedPreviewOnTimeout() {
        let fullText = String(repeating: "A", count: 400)
        let truncatedPreview = String(repeating: "A", count: 240) + "…"
        let card = makeTestCard(id: 950, preview: truncatedPreview)
        let detail = PasteDetailViewModel(
            id: 950,
            createdAtMs: 1_700_000_000_000,
            kind: .text,
            title: nil,
            sourceApp: nil,
            sourceIconPath: nil,
            fullText: fullText,
            html: nil,
            rtf: nil,
            url: nil,
            urlTitle: nil,
            colorArgb: nil,
            imagePath: nil,
            imageWidth: nil,
            imageHeight: nil,
            filePaths: [],
            sizeBytes: 400,
            favorite: false,
            isRemote: false,
            tagIds: []
        )

        // 1) Slow detail load (>2s, exceeding previous hardcoded 2s limit) still delivers full text.
        let slowPasteboard = NSPasteboard.withUniqueName()
        defer { slowPasteboard.releaseGlobally() }

        let slowItems = CardDragProvider.makeDraggingItems(
            for: card,
            cachedMultiFileURLs: [],
            loadDetailAsync: { completion in
                DispatchQueue.global(qos: .userInitiated).asyncAfter(deadline: .now() + 2.25) {
                    completion(detail)
                }
            },
            at: NSPoint(x: 50, y: 50)
        )
        XCTAssertEqual(slowItems.count, 1)
        let slowWriters = slowItems.compactMap { $0.item as? NSPasteboardWriting }
        XCTAssertEqual(slowWriters.count, 1)
        XCTAssertTrue(slowPasteboard.writeObjects(slowWriters))
        XCTAssertEqual(
            slowPasteboard.string(forType: .string),
            fullText,
            "Slow detail load must deliver full non-truncated text rather than preview"
        )

        // 2) Timeout must omit data rather than silently delivering the truncated preview.
        let timeoutPasteboard = NSPasteboard.withUniqueName()
        defer { timeoutPasteboard.releaseGlobally() }

        let timeoutItems = CardDragProvider.makeDraggingItems(
            for: card,
            cachedMultiFileURLs: [],
            loadDetailAsync: { completion in
                DispatchQueue.global(qos: .userInitiated).asyncAfter(deadline: .now() + 0.3) {
                    completion(detail)
                }
            },
            at: NSPoint(x: 50, y: 50),
            detailTimeout: 0.05
        )
        let timeoutWriters = timeoutItems.compactMap { $0.item as? NSPasteboardWriting }
        XCTAssertEqual(timeoutWriters.count, 1)
        XCTAssertTrue(timeoutPasteboard.writeObjects(timeoutWriters))
        XCTAssertNil(
            timeoutPasteboard.string(forType: .string),
            "Timed-out detail load must not silently deliver truncated card.preview"
        )
    }

    @MainActor
    func testPasteCardRowViewRendersCardDragSnapshotAtCardSizeAndScale() throws {
        let metrics = SearchWindowMetrics(searchWindowHeight: SearchWindowMetrics.defaultHeight)
        let textCard = makeTestCard(id: 951, preview: "Snapshot preview text")
        let rowView = PasteCardRowView(
            card: textCard,
            index: 0,
            metrics: metrics,
            isSelected: true,
            showTop9: false,
            relativeTime: "1m ago",
            tags: [],
            isEditingTitle: true,
            onSelect: {},
            onDoubleTap: {},
            onCopy: {},
            onPaste: { _ in },
            onOpenDetail: {},
            onToggleTag: { _ in },
            onDelete: {}
        )

        let lightSnapshot = try XCTUnwrap(
            rowView.renderDragSnapshotImage(colorScheme: .light, displayScale: 2.0)
        )
        XCTAssertEqual(lightSnapshot.size.width, metrics.cardSize, accuracy: 0.5)
        XCTAssertEqual(lightSnapshot.size.height, metrics.cardSize, accuracy: 0.5)

        let cgImage = try XCTUnwrap(lightSnapshot.cgImage(forProposedRect: nil, context: nil, hints: nil))
        XCTAssertEqual(cgImage.width, Int((metrics.cardSize * 2.0).rounded()))
        XCTAssertEqual(cgImage.height, Int((metrics.cardSize * 2.0).rounded()))

        let darkSnapshot = try XCTUnwrap(
            rowView.renderDragSnapshotImage(colorScheme: .dark, displayScale: 1.0)
        )
        XCTAssertEqual(darkSnapshot.size.width, metrics.cardSize, accuracy: 0.5)
        XCTAssertEqual(darkSnapshot.size.height, metrics.cardSize, accuracy: 0.5)

        let loadingCard = PasteCardViewModel(
            id: 952,
            createdAtMs: 1_700_000_000_000,
            kind: .text,
            preview: "",
            title: nil,
            sourceApp: nil,
            sourceIconPath: nil,
            thumbnailPath: nil,
            colorArgb: nil,
            fileCount: nil,
            charCount: nil,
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
            sizeBytes: 0,
            favorite: false,
            isRemote: false,
            isLoading: true
        )
        let loadingView = PasteCardRowView(
            card: loadingCard,
            index: 1,
            metrics: metrics,
            isSelected: false,
            showTop9: false,
            relativeTime: "",
            tags: [],
            onSelect: {},
            onDoubleTap: {},
            onCopy: {},
            onPaste: { _ in },
            onOpenDetail: {},
            onToggleTag: { _ in },
            onDelete: {}
        )
        let loadingSnapshot = try XCTUnwrap(
            loadingView.renderDragSnapshotImage(colorScheme: .light, displayScale: 2.0)
        )
        XCTAssertEqual(loadingSnapshot.size.width, metrics.cardSize, accuracy: 0.5)
        XCTAssertEqual(loadingSnapshot.size.height, metrics.cardSize, accuracy: 0.5)
    }

    @MainActor
    func testCardDragProviderUsesCustomCardSnapshotAndDeduplicatesMultiFileGhost() throws {
        let cardFrame = NSRect(x: 0, y: 0, width: 220, height: 220)
        let snapshot = NSImage(size: cardFrame.size)

        // 1) Single-item drag uses the custom snapshot at the exact card frame.
        let textCard = makeTestCard(id: 953, preview: "Drag snapshot card")
        let singleItems = CardDragProvider.makeDraggingItems(
            for: textCard,
            cachedMultiFileURLs: [],
            loadDetailAsync: { $0(nil) },
            at: NSPoint(x: 30, y: 40),
            dragImage: snapshot,
            dragFrame: cardFrame
        )
        XCTAssertEqual(singleItems.count, 1)
        XCTAssertEqual(singleItems[0].draggingFrame, cardFrame)
        XCTAssertEqual(singleItems[0].imageComponents?.count, 1)

        // 2) Multi-file drag emits one NSDraggingItem per URL, attaching the card snapshot only to
        //    the primary item so secondary items do not stack duplicate ghosts.
        let tmpDir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: tmpDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tmpDir) }
        let file1 = tmpDir.appendingPathComponent("a.txt")
        let file2 = tmpDir.appendingPathComponent("b.txt")
        try Data("a".utf8).write(to: file1)
        try Data("b".utf8).write(to: file2)

        let multiFileCard = PasteCardViewModel(
            id: 954,
            createdAtMs: 1_700_000_000_000,
            kind: .file,
            preview: "a.txt",
            title: "2 Files",
            sourceApp: nil,
            sourceIconPath: nil,
            thumbnailPath: nil,
            colorArgb: nil,
            fileCount: 2,
            charCount: nil,
            urlTitle: nil,
            urlRaw: nil,
            primaryFileName: "a.txt",
            primaryFilePath: file1.path,
            externalFolderName: nil,
            isRefFiles: false,
            imageWidth: nil,
            imageHeight: nil,
            richBackgroundArgb: nil,
            richPreviewHtml: nil,
            richPreviewRtf: nil,
            sizeBytes: 2,
            favorite: false,
            isRemote: false,
            isLoading: false
        )
        let multiItems = CardDragProvider.makeDraggingItems(
            for: multiFileCard,
            cachedMultiFileURLs: [file1, file2],
            loadDetailAsync: { $0(nil) },
            at: NSPoint(x: 30, y: 40),
            dragImage: snapshot,
            dragFrame: cardFrame
        )
        XCTAssertEqual(multiItems.count, 2)
        XCTAssertEqual(multiItems[0].draggingFrame, cardFrame)
        XCTAssertEqual(multiItems[0].imageComponents?.count, 1)
        XCTAssertEqual(multiItems[1].draggingFrame, cardFrame)
        XCTAssertTrue(multiItems[1].imageComponents?.isEmpty ?? true)
    }

    @MainActor
    func testDragSnapshotPreservesSmallAnimatedImageNativeSizeAndLoadedThumbnailAfterCacheMiss() throws {
        // 1) Pure helper check matching NSImageScaling.scaleProportionallyDown.
        XCTAssertEqual(
            PasteCardRowView.proportionallyDownFittedSize(
                imageSize: NSSize(width: 24, height: 24),
                containerSize: NSSize(width: 200, height: 150)
            ),
            CGSize(width: 24, height: 24)
        )
        XCTAssertEqual(
            PasteCardRowView.proportionallyDownFittedSize(
                imageSize: NSSize(width: 400, height: 200),
                containerSize: NSSize(width: 200, height: 150)
            ),
            CGSize(width: 200, height: 100)
        )

        func makeSolidImage(width: Int, height: Int, color: NSColor) -> NSImage {
            let image = NSImage(size: NSSize(width: width, height: height))
            image.lockFocus()
            color.setFill()
            NSRect(x: 0, y: 0, width: width, height: height).fill()
            image.unlockFocus()
            return image
        }

        func matchingPixelBoundingWidth(
            in image: NSImage,
            predicate: (_ r: UInt8, _ g: UInt8, _ b: UInt8) -> Bool
        ) throws -> Int {
            let cgImage = try XCTUnwrap(image.cgImage(forProposedRect: nil, context: nil, hints: nil))
            let width = cgImage.width
            let height = cgImage.height
            var bytes = [UInt8](repeating: 0, count: width * height * 4)
            let context = try XCTUnwrap(CGContext(
                data: &bytes,
                width: width,
                height: height,
                bitsPerComponent: 8,
                bytesPerRow: width * 4,
                space: CGColorSpaceCreateDeviceRGB(),
                bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
            ))
            context.draw(cgImage, in: CGRect(x: 0, y: 0, width: width, height: height))

            var minX = width
            var maxX = -1
            for y in 0..<height {
                for x in 0..<width {
                    let offset = (y * width + x) * 4
                    if predicate(bytes[offset], bytes[offset + 1], bytes[offset + 2]) {
                        minX = min(minX, x)
                        maxX = max(maxX, x)
                    }
                }
            }
            return maxX >= minX ? (maxX - minX + 1) : 0
        }

        let metrics = SearchWindowMetrics(searchWindowHeight: SearchWindowMetrics.defaultHeight)

        // 2) Small 24x24 animated image snapshot applies Kotlin SmartImageDisplayStrategy (.crop
        // for 1:1 in 252x192 where ratioDifference = 0.238 < 0.3) so it fills the full card width.
        let smallGifCard = PasteCardViewModel(
            id: 955,
            createdAtMs: 1_700_000_000_000,
            kind: .image,
            preview: "",
            title: "Small GIF",
            sourceApp: nil,
            sourceIconPath: nil,
            thumbnailPath: "/nonexistent/small.gif",
            colorArgb: nil,
            fileCount: 1,
            charCount: nil,
            urlTitle: nil,
            urlRaw: nil,
            primaryFileName: nil,
            primaryFilePath: nil,
            externalFolderName: nil,
            isRefFiles: false,
            imageWidth: 24,
            imageHeight: 24,
            richBackgroundArgb: nil,
            richPreviewHtml: nil,
            richPreviewRtf: nil,
            sizeBytes: 128,
            favorite: false,
            isRemote: false,
            isLoading: false
        )
        let smallGifView = PasteCardRowView(
            card: smallGifCard,
            index: 0,
            metrics: metrics,
            isSelected: false,
            showTop9: false,
            relativeTime: "",
            tags: [],
            onSelect: {},
            onDoubleTap: {},
            onCopy: {},
            onPaste: { _ in },
            onOpenDetail: {},
            onToggleTag: { _ in },
            onDelete: {}
        )
        let smallGreen = makeSolidImage(width: 24, height: 24, color: NSColor(calibratedRed: 0, green: 1, blue: 0, alpha: 1))
        let animatedSnapshot = try XCTUnwrap(
            smallGifView.renderDragSnapshotImage(
                colorScheme: .light,
                displayScale: 1.0,
                loadedThumbnail: smallGreen,
                isAnimatedImage: true
            )
        )
        let greenWidth = try matchingPixelBoundingWidth(in: animatedSnapshot) { r, g, b in
            g > 200 && r < 40 && b < 40
        }
        XCTAssertEqual(greenWidth, Int(metrics.cardSize), accuracy: 2, "Square 24x24 animated GIF must crop-fill the full card width matching Kotlin SmartImageDisplayStrategy")

        // 3) Static image snapshot must reuse loadedThumbnail even when ImageCache.shared has no entry.
        let staticCard = PasteCardViewModel(
            id: 956,
            createdAtMs: 1_700_000_000_000,
            kind: .image,
            preview: "",
            title: "Evicted PNG",
            sourceApp: nil,
            sourceIconPath: nil,
            thumbnailPath: "/nonexistent/evicted-\(UUID().uuidString).png",
            colorArgb: nil,
            fileCount: 1,
            charCount: nil,
            urlTitle: nil,
            urlRaw: nil,
            primaryFileName: nil,
            primaryFilePath: nil,
            externalFolderName: nil,
            isRefFiles: false,
            imageWidth: 100,
            imageHeight: 100,
            richBackgroundArgb: nil,
            richPreviewHtml: nil,
            richPreviewRtf: nil,
            sizeBytes: 1024,
            favorite: false,
            isRemote: false,
            isLoading: false
        )
        let staticView = PasteCardRowView(
            card: staticCard,
            index: 0,
            metrics: metrics,
            isSelected: false,
            showTop9: false,
            relativeTime: "",
            tags: [],
            onSelect: {},
            onDoubleTap: {},
            onCopy: {},
            onPaste: { _ in },
            onOpenDetail: {},
            onToggleTag: { _ in },
            onDelete: {}
        )
        let redImage = makeSolidImage(width: 100, height: 100, color: NSColor(calibratedRed: 1, green: 0, blue: 0, alpha: 1))
        let staticSnapshot = try XCTUnwrap(
            staticView.renderDragSnapshotImage(
                colorScheme: .light,
                displayScale: 1.0,
                loadedThumbnail: redImage,
                isAnimatedImage: false
            )
        )
        let redWidth = try matchingPixelBoundingWidth(in: staticSnapshot) { r, g, b in
            r > 200 && g < 40 && b < 40
        }
        XCTAssertGreaterThan(redWidth, 80, "Static image snapshot must render loadedThumbnail even after shared cache eviction")
    }

    @MainActor
    func testPasteCardGapClickFollowedByAdjacentCardDoubleClickCountDoesNotPaste() {
        let metrics = SearchWindowMetrics(searchWindowHeight: SearchWindowMetrics.defaultHeight)
        let card1 = makeTestCard(id: 911, preview: "First card")
        let card2 = makeTestCard(id: 912, preview: "Second card")
        let gap = SearchWindowMetrics.padding
        let totalWidth = metrics.cardSize * 2 + gap

        var card2SelectCount = 0
        var card2DoubleTapCount = 0

        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: totalWidth, height: metrics.cardSize),
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        let hostingView = NSHostingView(
            rootView: HStack(spacing: gap) {
                PasteCardRowView(
                    card: card1,
                    index: 0,
                    metrics: metrics,
                    isSelected: true,
                    showTop9: false,
                    relativeTime: "now",
                    tags: [],
                    onSelect: {},
                    onDoubleTap: {},
                    onCopy: {},
                    onPaste: { _ in },
                    onOpenDetail: {},
                    onToggleTag: { _ in },
                    onDelete: {}
                )
                PasteCardRowView(
                    card: card2,
                    index: 1,
                    metrics: metrics,
                    isSelected: false,
                    showTop9: false,
                    relativeTime: "now",
                    tags: [],
                    onSelect: { card2SelectCount += 1 },
                    onDoubleTap: { card2DoubleTapCount += 1 },
                    onCopy: {},
                    onPaste: { _ in },
                    onOpenDetail: {},
                    onToggleTag: { _ in },
                    onDelete: {}
                )
            }
            .frame(width: totalWidth, height: metrics.cardSize)
        )
        hostingView.frame = NSRect(origin: .zero, size: NSSize(width: totalWidth, height: metrics.cardSize))
        window.contentView = hostingView
        window.orderFrontRegardless()
        defer { window.orderOut(nil) }
        window.layoutIfNeeded()
        hostingView.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.05))

        func sendClick(at point: NSPoint, clickCount: Int, timestamp: TimeInterval) {
            guard let down = NSEvent.mouseEvent(
                with: .leftMouseDown,
                location: point,
                modifierFlags: [],
                timestamp: timestamp,
                windowNumber: window.windowNumber,
                context: nil,
                eventNumber: 1,
                clickCount: clickCount,
                pressure: 1.0
            ),
            let up = NSEvent.mouseEvent(
                with: .leftMouseUp,
                location: point,
                modifierFlags: [],
                timestamp: timestamp + 0.01,
                windowNumber: window.windowNumber,
                context: nil,
                eventNumber: 2,
                clickCount: clickCount,
                pressure: 0.0
            ) else {
                XCTFail("Failed to construct mouse events")
                return
            }
            window.sendEvent(down)
            window.sendEvent(up)
            RunLoop.main.run(until: Date().addingTimeInterval(0.02))
        }

        // First click lands in the gap just to the left of card2; second click 150ms later
        // lands 2pt inside card2 with clickCount == 2. Card2 must never trigger paste.
        let t0 = ProcessInfo.processInfo.systemUptime
        let card2LeftEdge = metrics.cardSize + gap
        sendClick(at: NSPoint(x: card2LeftEdge - 1, y: 60), clickCount: 1, timestamp: t0)
        sendClick(at: NSPoint(x: card2LeftEdge + 1, y: 60), clickCount: 2, timestamp: t0 + 0.15)
        XCTAssertEqual(card2DoubleTapCount, 0, "Gap click followed by clickCount == 2 on adjacent card must not paste")

        // A direct single click at the exact same edge point selects card2 immediately.
        let beforeEdgeClick = card2SelectCount
        sendClick(at: NSPoint(x: card2LeftEdge + 1, y: 60), clickCount: 1, timestamp: t0 + 0.8)
        XCTAssertEqual(card2SelectCount, beforeEdgeClick + 1, "Single click on card2 edge should select immediately")
        XCTAssertEqual(card2DoubleTapCount, 0)

        // A true double-click inside card2 still pastes once.
        let t1 = t0 + 1.5
        sendClick(at: NSPoint(x: card2LeftEdge + 40, y: 60), clickCount: 1, timestamp: t1)
        sendClick(at: NSPoint(x: card2LeftEdge + 40, y: 60), clickCount: 2, timestamp: t1 + 0.1)
        XCTAssertEqual(card2DoubleTapCount, 1, "True in-card double-click should paste once")
    }

    func testCardDragProviderUsesFullDetailAndAllMultiFileURLs() throws {
        let fullText = String(repeating: "A", count: 400)
        let truncatedCard = makeTestCard(id: 99, preview: String(repeating: "A", count: 240) + "…")
        let detail = PasteDetailViewModel(
            id: 99,
            createdAtMs: 1_700_000_000_099,
            kind: .text,
            title: nil,
            sourceApp: "Notes",
            sourceIconPath: nil,
            fullText: fullText,
            html: nil,
            rtf: nil,
            url: nil,
            urlTitle: nil,
            colorArgb: nil,
            imagePath: nil,
            imageWidth: nil,
            imageHeight: nil,
            filePaths: [],
            sizeBytes: 400,
            favorite: false,
            isRemote: false,
            tagIds: []
        )

        var loaderInvokedSynchronously = false
        let provider = CardDragProvider.makeItemProvider(for: truncatedCard) { completion in
            loaderInvokedSynchronously = true
            DispatchQueue.global(qos: .userInitiated).async {
                completion(detail)
            }
        }
        XCTAssertFalse(loaderInvokedSynchronously, "makeItemProvider must return immediately without blocking main thread")

        let exp = expectation(description: "load full text")
        var loaded: String?
        _ = provider.loadDataRepresentation(forTypeIdentifier: "public.utf8-plain-text") { data, _ in
            if let data {
                loaded = String(data: data, encoding: .utf8)
            }
            exp.fulfill()
        }
        wait(for: [exp], timeout: 2.0)
        XCTAssertEqual(loaded, fullText)

        // Verify multi-file URL resolution returns all existing files.
        let tmpDir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: tmpDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tmpDir) }
        let f1 = tmpDir.appendingPathComponent("a.txt")
        let f2 = tmpDir.appendingPathComponent("b.txt")
        try "1".write(to: f1, atomically: true, encoding: .utf8)
        try "2".write(to: f2, atomically: true, encoding: .utf8)

        let fileDetail = PasteDetailViewModel(
            id: 100,
            createdAtMs: 1_700_000_000_100,
            kind: .file,
            title: nil,
            sourceApp: "Finder",
            sourceIconPath: nil,
            fullText: nil,
            html: nil,
            rtf: nil,
            url: nil,
            urlTitle: nil,
            colorArgb: nil,
            imagePath: nil,
            imageWidth: nil,
            imageHeight: nil,
            filePaths: [f1.path, f2.path],
            sizeBytes: 2,
            favorite: false,
            isRemote: false,
            tagIds: []
        )
        let urls = CardDragProvider.fileURLs(for: makeTestCard(id: 100), detail: fileDetail)
        XCTAssertEqual(urls.map(\.path), [f1.path, f2.path])

        // Verify image drag provider exposes both concrete image data (public.png / public.image)
        // and public.file-url asynchronously without blocking the main thread.
        let pngURL = tmpDir.appendingPathComponent("sample.png")
        let pngBytes = Data([0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x01])
        try pngBytes.write(to: pngURL)

        let imageCard = PasteCardViewModel(
            id: 101,
            createdAtMs: 1_700_000_000_101,
            kind: .image,
            preview: "sample.png",
            title: nil,
            sourceApp: "Preview",
            sourceIconPath: nil,
            thumbnailPath: pngURL.path,
            colorArgb: nil,
            fileCount: 1,
            charCount: nil,
            urlTitle: nil,
            urlRaw: nil,
            primaryFileName: "sample.png",
            primaryFilePath: pngURL.path,
            externalFolderName: nil,
            isRefFiles: false,
            imageWidth: 1,
            imageHeight: 1,
            richBackgroundArgb: nil,
            richPreviewHtml: nil,
            richPreviewRtf: nil,
            sizeBytes: Int64(pngBytes.count),
            favorite: false,
            isRemote: false,
            isLoading: false
        )
        let imageDetail = PasteDetailViewModel(
            id: 101,
            createdAtMs: 1_700_000_000_101,
            kind: .image,
            title: nil,
            sourceApp: "Preview",
            sourceIconPath: nil,
            fullText: nil,
            html: nil,
            rtf: nil,
            url: nil,
            urlTitle: nil,
            colorArgb: nil,
            imagePath: pngURL.path,
            imageWidth: 1,
            imageHeight: 1,
            filePaths: [pngURL.path],
            sizeBytes: Int64(pngBytes.count),
            favorite: false,
            isRemote: false,
            tagIds: []
        )
        let imageProvider = CardDragProvider.makeItemProvider(for: imageCard) { completion in
            DispatchQueue.global(qos: .userInitiated).async {
                completion(imageDetail)
            }
        }
        XCTAssertTrue(imageProvider.hasItemConformingToTypeIdentifier("public.image"))
        XCTAssertTrue(imageProvider.hasItemConformingToTypeIdentifier("public.png"))
        XCTAssertTrue(imageProvider.hasItemConformingToTypeIdentifier("public.file-url"))

        let pngExp = expectation(description: "load png image bytes")
        var loadedPng: Data?
        _ = imageProvider.loadDataRepresentation(forTypeIdentifier: "public.png") { data, _ in
            loadedPng = data
            pngExp.fulfill()
        }
        wait(for: [pngExp], timeout: 2.0)
        XCTAssertEqual(loadedPng, pngBytes)
    }

    @MainActor
    func testMultiFileDragOverlayHandlesSingleAndDoubleClickWithoutSwallowing() throws {
        let view = MultiFileDragNSView(frame: NSRect(x: 0, y: 0, width: 200, height: 150))
        var selectCount = 0
        var doubleTapCount = 0
        view.onSelect = { selectCount += 1 }
        view.onDoubleTap = { doubleTapCount += 1 }

        let singleDown = try XCTUnwrap(NSEvent.mouseEvent(
            with: .leftMouseDown,
            location: NSPoint(x: 50, y: 50),
            modifierFlags: [],
            timestamp: 0,
            windowNumber: 0,
            context: nil,
            eventNumber: 1,
            clickCount: 1,
            pressure: 1
        ))
        let singleUp = try XCTUnwrap(NSEvent.mouseEvent(
            with: .leftMouseUp,
            location: NSPoint(x: 50, y: 50),
            modifierFlags: [],
            timestamp: 0.05,
            windowNumber: 0,
            context: nil,
            eventNumber: 2,
            clickCount: 1,
            pressure: 0
        ))
        view.mouseDown(with: singleDown)
        view.mouseUp(with: singleUp)
        XCTAssertEqual(selectCount, 1)
        XCTAssertEqual(doubleTapCount, 0)

        let doubleDown = try XCTUnwrap(NSEvent.mouseEvent(
            with: .leftMouseDown,
            location: NSPoint(x: 50, y: 50),
            modifierFlags: [],
            timestamp: 0.1,
            windowNumber: 0,
            context: nil,
            eventNumber: 3,
            clickCount: 2,
            pressure: 1
        ))
        let doubleUp = try XCTUnwrap(NSEvent.mouseEvent(
            with: .leftMouseUp,
            location: NSPoint(x: 50, y: 50),
            modifierFlags: [],
            timestamp: 0.15,
            windowNumber: 0,
            context: nil,
            eventNumber: 4,
            clickCount: 2,
            pressure: 0
        ))
        view.mouseDown(with: doubleDown)
        view.mouseUp(with: doubleUp)
        XCTAssertEqual(selectCount, 2)
        XCTAssertEqual(doubleTapCount, 1)
    }
}
