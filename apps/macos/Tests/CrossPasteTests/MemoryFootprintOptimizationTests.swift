import AppKit
@testable import CrossPasteCore
import CrossPasteFFI
import SwiftUI
import XCTest

final class MemoryFootprintOptimizationTests: XCTestCase {
    func testTrayIconLoaderDownsamplesHighResMenuBarAsset() throws {
        let icon = try XCTUnwrap(TrayIconLoader.loadMenuBarIcon())
        XCTAssertTrue(icon.isTemplate)
        XCTAssertEqual(icon.size, TrayIconLoader.iconPointSize)
        if let cgImage = icon.cgImage(forProposedRect: nil, context: nil, hints: nil) {
            XCTAssertLessThanOrEqual(
                max(cgImage.width, cgImage.height),
                TrayIconLoader.maxPixelSize,
                "Tray icon must be downsampled instead of decoding the full 1602x1602 PNG"
            )
        }
    }

    func testAppIconLoaderDownsamplesRuntimeIconAsset() throws {
        let icon = try XCTUnwrap(AppIconLoader.loadAppIcon())
        XCTAssertTrue(icon.isValid)
        XCTAssertFalse(icon.isTemplate)
        if let cgImage = icon.cgImage(forProposedRect: nil, context: nil, hints: nil) {
            XCTAssertLessThanOrEqual(
                max(cgImage.width, cgImage.height),
                AppIconLoader.maxPixelSize,
                "Runtime app icon must be capped to 256px to avoid 32MB AppKit snapshots"
            )
        }
    }

    func testImageCacheTrimTransientCachesEvictsThumbnailsAndCapsSourceIcons() throws {
        let width = 64
        let height = 64
        var rgba = [UInt8](repeating: 255, count: width * height * 4)
        let colorSpace = CGColorSpaceCreateDeviceRGB()
        let bitmapInfo = CGImageAlphaInfo.premultipliedLast.rawValue | CGBitmapInfo.byteOrder32Big.rawValue
        let cgImage: CGImage = try rgba.withUnsafeMutableBytes { buf in
            let ctx = try XCTUnwrap(CGContext(
                data: buf.baseAddress,
                width: width,
                height: height,
                bitsPerComponent: 8,
                bytesPerRow: width * 4,
                space: colorSpace,
                bitmapInfo: bitmapInfo
            ))
            return try XCTUnwrap(ctx.makeImage())
        }
        let pngData = try XCTUnwrap(NSBitmapImageRep(cgImage: cgImage).representation(using: .png, properties: [:]))
        let url = FileManager.default.temporaryDirectory
            .appendingPathComponent("crosspaste-trim-\(UUID().uuidString).png")
        try pngData.write(to: url)
        defer { try? FileManager.default.removeItem(at: url) }

        let cache = ImageCache(thumbnailCountLimit: 16, maxSourceIconEntries: 16)
        let expThumb = expectation(description: "thumb")
        cache.loadImage(path: url.path, maxPixelSize: 64, transform: .none) { _ in expThumb.fulfill() }
        wait(for: [expThumb], timeout: 3.0)

        let expIcon1 = expectation(description: "icon1")
        cache.loadImage(path: url.path, maxPixelSize: 48, transform: .sideCardCrop) { _ in expIcon1.fulfill() }
        wait(for: [expIcon1], timeout: 3.0)

        let expIcon2 = expectation(description: "icon2")
        cache.loadImage(path: url.path, maxPixelSize: 64, transform: .sideCardCrop) { _ in expIcon2.fulfill() }
        wait(for: [expIcon2], timeout: 3.0)

        XCTAssertNotNil(cache.cachedImage(forPath: url.path, maxPixelSize: 64, transform: .none))
        XCTAssertNotNil(cache.cachedImage(forPath: url.path, maxPixelSize: 48, transform: .sideCardCrop))
        XCTAssertNotNil(cache.cachedImage(forPath: url.path, maxPixelSize: 64, transform: .sideCardCrop))

        cache.trimTransientCaches(maxRetainedSourceIcons: 1)

        XCTAssertNil(cache.cachedImage(forPath: url.path, maxPixelSize: 64, transform: .none))
        XCTAssertNil(cache.cachedImage(forPath: url.path, maxPixelSize: 48, transform: .sideCardCrop))
        XCTAssertNotNil(cache.cachedImage(forPath: url.path, maxPixelSize: 64, transform: .sideCardCrop))
    }

    @MainActor
    func testFloatingPanelControllerLazyCreationAndIdleTeardownReleasesPanelAndItems() async throws {
        _ = NSApplication.shared
        let store = HistoryStore(pageSize: 10)
        let lifecycle = AppLifecycleController()
        let controller = FloatingPanelController(
            store: store,
            lifecycle: lifecycle,
            idleTeardownDelaySeconds: 0.05
        )

        XCTAssertFalse(
            controller.hasResidentPanel,
            "FloatingPanelController must not allocate an NSPanel or NSHostingView before first use"
        )
        controller.updateThemeMode(.light)
        XCTAssertEqual(controller.panelAppearanceName, .vibrantLight)
        XCTAssertFalse(controller.hasResidentPanel)

        controller.applyBottomDockedFrame(
            screenFrame: NSRect(x: 0, y: 0, width: 1440, height: 900),
            height: SearchWindowMetrics.defaultHeight
        )
        XCTAssertTrue(controller.hasResidentPanel)

        store.applySnapshot(
            HistorySnapshot(
                revision: 1,
                queryGeneration: store.currentGeneration,
                items: [
                    PasteCardViewModel(
                        id: 42,
                        createdAtMs: 1_700_000_000_000,
                        kind: .text,
                        preview: "idle teardown test",
                        title: nil,
                        sourceApp: "Notes",
                        sourceIconPath: nil,
                        thumbnailPath: nil,
                        colorArgb: nil,
                        fileCount: nil,
                        charCount: 18,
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
                        sizeBytes: 18,
                        favorite: false,
                        isRemote: false,
                        isLoading: false
                    ),
                ],
                nextCursor: nil,
                hasMore: false
            )
        )
        XCTAssertEqual(store.items.count, 1)

        controller.hidePanel(restoreFocus: false)
        try await Task.sleep(for: .milliseconds(120))

        XCTAssertFalse(controller.hasResidentPanel, "Hidden search panel must tear down after idle grace period")
        XCTAssertTrue(store.items.isEmpty, "Hidden HistoryStore items must be released after idle grace period")
    }

    @MainActor
    func testMainWindowControllerIdleTeardownReleasesWindowWhenHidden() async throws {
        _ = NSApplication.shared
        let localeStore = LocaleStore()
        let settingsStore = SettingsStore(localeStore: localeStore)
        let controller = MainWindowController(
            localeStore: localeStore,
            settingsStore: settingsStore,
            idleTeardownDelaySeconds: 0.05
        )

        XCTAssertFalse(controller.hasResidentWindow)
        controller.show(route: .settings)
        XCTAssertTrue(controller.hasResidentWindow)
        XCTAssertTrue(controller.isVisible)

        controller.hide()
        XCTAssertFalse(controller.isVisible)
        for _ in 0..<20 where controller.hasResidentWindow {
            try await Task.sleep(for: .milliseconds(30))
        }

        XCTAssertFalse(controller.hasResidentWindow, "Hidden Main Window must release its NSWindow and hosting tree after idle grace period")
    }

    @MainActor
    func testBubbleAndPastePanelControllersAllocateWindowsLazily() {
        _ = NSApplication.shared
        let localeStore = LocaleStore()
        let bubble = BubbleWindowController(localeStore: localeStore)
        XCTAssertFalse(bubble.hasResidentWindow)
        XCTAssertFalse(bubble.isVisible)

        let pastePanel = PastePanelWindowController(
            lifecycle: AppLifecycleController(),
            localeStore: localeStore,
            notificationStore: NotificationStore(),
            fullscreenPollIntervalNanoseconds: 0,
            fullscreenProbe: { _, _ in false },
            listIdleTeardownDelaySeconds: 0.05
        )
        XCTAssertFalse(pastePanel.hasResidentButtonWindow)
        XCTAssertFalse(pastePanel.hasResidentListWindow)

        pastePanel.applySettings(
            showButton: true,
            buttonSize: .normal,
            themeMode: .system,
            fontURI: ""
        )
        XCTAssertTrue(pastePanel.hasResidentButtonWindow)
        XCTAssertFalse(pastePanel.hasResidentListWindow)

        pastePanel.applySettings(
            showButton: false,
            buttonSize: .normal,
            themeMode: .system,
            fontURI: ""
        )
        XCTAssertFalse(pastePanel.hasResidentButtonWindow)
        XCTAssertFalse(pastePanel.hasResidentListWindow)
    }

    func testMainWindowTargetUsableFrameRestoresPreviousSecondaryDisplayAndFallsBackWhenDisconnected() {
        let primaryFrame = NSRect(x: 0, y: 0, width: 1440, height: 900)
        let primaryVisible = NSRect(x: 0, y: 0, width: 1440, height: 875)
        let secondaryFrame = NSRect(x: 1440, y: 0, width: 1440, height: 900)
        let secondaryVisible = NSRect(x: 1440, y: 0, width: 1440, height: 875)
        let previousOnSecondary = NSRect(x: 1600, y: 100, width: 600, height: 700)

        let resolvedUsable = MainWindowMetrics.targetUsableFrame(
            forPreviousFrame: previousOnSecondary,
            displays: [
                (frame: primaryFrame, visibleFrame: primaryVisible),
                (frame: secondaryFrame, visibleFrame: secondaryVisible),
            ],
            fallbackVisibleFrame: primaryVisible
        )
        XCTAssertEqual(resolvedUsable, secondaryVisible)

        let reclamped = MainWindowMetrics.reclampedFrame(
            preservingTopLeftOf: previousOnSecondary,
            in: resolvedUsable
        )
        XCTAssertEqual(reclamped.origin.x, 1600, accuracy: 0.5)

        // When the previous display is disconnected, fall back to the active main screen.
        let fallbackUsable = MainWindowMetrics.targetUsableFrame(
            forPreviousFrame: previousOnSecondary,
            displays: [(frame: primaryFrame, visibleFrame: primaryVisible)],
            fallbackVisibleFrame: primaryVisible
        )
        XCTAssertEqual(fallbackUsable, primaryVisible)
    }

    @MainActor
    func testMultiFilePasteCardRowViewDoesNotReloadDetailAcrossHeightPreviewAndThemeChanges() async throws {
        _ = NSApplication.shared
        let card = PasteCardViewModel(
            id: 909,
            createdAtMs: 1_700_000_000_000,
            kind: .file,
            preview: "3 files",
            title: "Archive",
            sourceApp: "Finder",
            sourceIconPath: nil,
            thumbnailPath: nil,
            colorArgb: nil,
            fileCount: 3,
            charCount: nil,
            urlTitle: nil,
            urlRaw: nil,
            primaryFileName: "a.txt",
            primaryFilePath: "/tmp/a.txt",
            externalFolderName: nil,
            isRefFiles: false,
            imageWidth: nil,
            imageHeight: nil,
            richBackgroundArgb: nil,
            richPreviewHtml: nil,
            richPreviewRtf: nil,
            sizeBytes: 1024,
            favorite: false,
            isRemote: false,
            isLoading: false
        )

        final class Counter: @unchecked Sendable {
            private let lock = NSLock()
            private var _count = 0
            func increment() {
                lock.lock()
                _count += 1
                lock.unlock()
            }
            var value: Int {
                lock.lock()
                defer { lock.unlock() }
                return _count
            }
        }
        let detailRequestCounter = Counter()
        let localeStore = LocaleStore()

        func makeRootView(height: CGFloat, isDark: Bool) -> some View {
            let theme = CrossPasteTheme.resolve(isDark: isDark, fontFamily: nil)
            return PasteCardRowView(
                card: card,
                index: 0,
                metrics: SearchWindowMetrics(searchWindowHeight: height),
                isSelected: false,
                showTop9: false,
                relativeTime: "now",
                localeStore: localeStore,
                onDoubleTap: {},
                onCopy: {},
                onPaste: { _ in },
                onOpenDetail: {},
                onToggleTag: { _ in },
                onLoadDetailForDragAsync: { done in
                    detailRequestCounter.increment()
                    DispatchQueue.global().asyncAfter(deadline: .now() + 0.05) {
                        done(nil)
                    }
                },
                onDelete: {}
            )
            .environment(\.crossPasteTheme, theme)
            .environment(\.colorScheme, isDark ? .dark : .light)
        }

        let hosting = NSHostingView(rootView: AnyView(makeRootView(height: 300, isDark: false)))
        hosting.frame = NSRect(x: 0, y: 0, width: 320, height: 320)
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 320, height: 320),
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        window.contentView = hosting
        window.orderFrontRegardless()
        defer { window.orderOut(nil) }

        window.layoutIfNeeded()
        try await Task.sleep(for: .milliseconds(30))
        XCTAssertEqual(detailRequestCounter.value, 1)

        // Simulate dragging the Appearance height slider + toggling theme while detail request is
        // in-flight and after it completes.
        for step in 1 ... 10 {
            let height = CGFloat(300 + step * 10)
            hosting.rootView = AnyView(makeRootView(height: height, isDark: step.isMultiple(of: 2)))
            hosting.layoutSubtreeIfNeeded()
            try await Task.sleep(for: .milliseconds(10))
        }

        try await Task.sleep(for: .milliseconds(80))
        XCTAssertEqual(
            detailRequestCounter.value,
            1,
            "Resizing search window height preview or toggling theme must not re-fetch multi-file drag detail"
        )
    }

    @MainActor
    func testIncompleteMultiFilePreloadRetriesOnReappearAndDeduplicatesOnceComplete() async throws {
        _ = NSApplication.shared
        let tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("crosspaste-retry-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tempDir) }

        let fileURLs = (1 ... 3).map { tempDir.appendingPathComponent("f\($0).txt") }
        let filePaths = fileURLs.map(\.path)

        let multiFileCard = PasteCardViewModel(
            id: 910,
            createdAtMs: 1_700_000_000_000,
            kind: .file,
            preview: "3 files",
            title: "Batch",
            sourceApp: "Finder",
            sourceIconPath: nil,
            thumbnailPath: nil,
            colorArgb: nil,
            fileCount: 3,
            charCount: nil,
            urlTitle: nil,
            urlRaw: nil,
            primaryFileName: "f1.txt",
            primaryFilePath: filePaths[0],
            externalFolderName: nil,
            isRefFiles: true,
            imageWidth: nil,
            imageHeight: nil,
            richBackgroundArgb: nil,
            richPreviewHtml: nil,
            richPreviewRtf: nil,
            sizeBytes: 300,
            favorite: false,
            isRemote: false,
            isLoading: false
        )

        let detail = PasteDetailViewModel(
            id: multiFileCard.id,
            createdAtMs: multiFileCard.createdAtMs,
            kind: .file,
            title: multiFileCard.title,
            sourceApp: multiFileCard.sourceApp,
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
            filePaths: filePaths,
            sizeBytes: 300,
            favorite: false,
            isRemote: false,
            tagIds: []
        )

        final class Counter: @unchecked Sendable {
            private let lock = NSLock()
            private var _count = 0
            func increment() {
                lock.lock()
                _count += 1
                lock.unlock()
            }
            var value: Int {
                lock.lock()
                defer { lock.unlock() }
                return _count
            }
        }

        let counter = Counter()
        let localeStore = LocaleStore()
        let metrics = SearchWindowMetrics(searchWindowHeight: SearchWindowMetrics.defaultHeight)
        let theme = CrossPasteTheme.resolve(isDark: false, fontFamily: nil)

        // Build a horizontal LazyHStack where card 0 can scroll far offscreen and back while
        // preserving its SwiftUI @State across appearances.
        let fillerCards: [PasteCardViewModel] = (1 ... 12).map { idx in
            PasteCardViewModel(
                id: Int64(1000 + idx),
                createdAtMs: 1_700_000_000_000 - Int64(idx),
                kind: .text,
                preview: "filler \(idx)",
                title: "Filler \(idx)",
                sourceApp: nil,
                sourceIconPath: nil,
                thumbnailPath: nil,
                colorArgb: nil,
                fileCount: nil,
                charCount: 8,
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
                sizeBytes: 8,
                favorite: false,
                isRemote: false,
                isLoading: false
            )
        }
        let allCards = [multiFileCard] + fillerCards

        let rootView = ScrollView(.horizontal) {
            LazyHStack(spacing: SearchWindowMetrics.padding) {
                ForEach(Array(allCards.enumerated()), id: \.element.id) { index, card in
                    PasteCardRowView(
                        card: card,
                        index: index,
                        metrics: metrics,
                        isSelected: false,
                        showTop9: false,
                        relativeTime: "now",
                        localeStore: localeStore,
                        onDoubleTap: {},
                        onCopy: {},
                        onPaste: { _ in },
                        onOpenDetail: {},
                        onToggleTag: { _ in },
                        onLoadDetailForDragAsync: { done in
                            if card.id == multiFileCard.id {
                                counter.increment()
                                done(detail)
                            } else {
                                done(nil)
                            }
                        },
                        onDelete: {}
                    )
                }
            }
        }
        .environment(\.crossPasteTheme, theme)
        .environment(\.colorScheme, .light)

        let hosting = NSHostingView(rootView: rootView)
        hosting.frame = NSRect(x: 0, y: 0, width: 400, height: 320)
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 400, height: 320),
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        window.contentView = hosting
        window.orderFrontRegardless()
        defer { window.orderOut(nil) }

        window.layoutIfNeeded()
        hosting.layoutSubtreeIfNeeded()
        try await Task.sleep(for: .milliseconds(80))

        // 1) Files do not exist yet: initial preload runs once and returns empty.
        XCTAssertEqual(counter.value, 1)

        // Find the horizontal NSScrollView so we can scroll card 0 offscreen and back.
        func findScrollView(in view: NSView) -> NSScrollView? {
            if let sv = view as? NSScrollView, let doc = sv.documentView, doc.bounds.width > sv.contentView.bounds.width + 1 {
                return sv
            }
            for child in view.subviews {
                if let found = findScrollView(in: child) { return found }
            }
            return nil
        }

        let scrollView = try XCTUnwrap(findScrollView(in: hosting))
        let clipView = scrollView.contentView

        // 2) Scroll card 0 far offscreen so `.onDisappear` fires, then create all 3 files on disk.
        clipView.scroll(to: NSPoint(x: 2400, y: 0))
        scrollView.reflectScrolledClipView(clipView)
        hosting.layoutSubtreeIfNeeded()
        try await Task.sleep(for: .milliseconds(80))

        for url in fileURLs {
            try Data("ok".utf8).write(to: url)
        }

        // 3) Scroll back to card 0: incomplete preload must retry and resolve all 3 files.
        clipView.scroll(to: NSPoint(x: 0, y: 0))
        scrollView.reflectScrolledClipView(clipView)
        hosting.layoutSubtreeIfNeeded()
        try await Task.sleep(for: .milliseconds(80))
        XCTAssertEqual(
            counter.value,
            2,
            "Incomplete multi-file preload must retry when the card reappears"
        )

        // 4) Scroll offscreen and back again after a complete 3-file preload: must remain deduplicated.
        clipView.scroll(to: NSPoint(x: 2400, y: 0))
        scrollView.reflectScrolledClipView(clipView)
        hosting.layoutSubtreeIfNeeded()
        try await Task.sleep(for: .milliseconds(80))

        clipView.scroll(to: NSPoint(x: 0, y: 0))
        scrollView.reflectScrolledClipView(clipView)
        hosting.layoutSubtreeIfNeeded()
        try await Task.sleep(for: .milliseconds(80))
        XCTAssertEqual(
            counter.value,
            2,
            "Completed multi-file preload must stay deduplicated across subsequent reappearances"
        )
    }

    @MainActor
    func testMainWindowControllerDefersIdleTeardownWhileDeviceDialogIsOpen() async throws {
        _ = NSApplication.shared
        let localeStore = LocaleStore()
        let settingsStore = SettingsStore(localeStore: localeStore)
        let devicesStore = DevicesStore()
        let controller = MainWindowController(
            localeStore: localeStore,
            settingsStore: settingsStore,
            devicesStore: devicesStore,
            idleTeardownDelaySeconds: 0.05
        )

        controller.show(route: .devices)
        XCTAssertTrue(controller.hasResidentWindow)

        devicesStore.activeDialog = .addDevice
        controller.hide()
        try await Task.sleep(for: .milliseconds(150))

        XCTAssertTrue(
            controller.hasResidentWindow,
            "Main window must defer idle teardown while a device dialog with editable state is open"
        )

        // Once the dialog is dismissed and the window hides again, idle teardown proceeds normally.
        controller.show(route: .devices)
        devicesStore.activeDialog = nil
        controller.hide()
        for _ in 0..<20 where controller.hasResidentWindow {
            try await Task.sleep(for: .milliseconds(30))
        }
        XCTAssertFalse(controller.hasResidentWindow)
    }

    @MainActor
    func testMultiFilePreloadRetriesWhenCardReappearsDuringDelayedIncompleteRequest() async throws {
        _ = NSApplication.shared
        let tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("crosspaste-inflight-retry-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tempDir) }

        let fileURLs = (1 ... 3).map { tempDir.appendingPathComponent("f\($0).txt") }
        let filePaths = fileURLs.map(\.path)

        let multiFileCard = PasteCardViewModel(
            id: 911,
            createdAtMs: 1_700_000_000_000,
            kind: .file,
            preview: "3 files",
            title: "Delayed Batch",
            sourceApp: "Finder",
            sourceIconPath: nil,
            thumbnailPath: nil,
            colorArgb: nil,
            fileCount: 3,
            charCount: nil,
            urlTitle: nil,
            urlRaw: nil,
            primaryFileName: "f1.txt",
            primaryFilePath: filePaths[0],
            externalFolderName: nil,
            isRefFiles: true,
            imageWidth: nil,
            imageHeight: nil,
            richBackgroundArgb: nil,
            richPreviewHtml: nil,
            richPreviewRtf: nil,
            sizeBytes: 300,
            favorite: false,
            isRemote: false,
            isLoading: false
        )

        let detail = PasteDetailViewModel(
            id: multiFileCard.id,
            createdAtMs: multiFileCard.createdAtMs,
            kind: .file,
            title: multiFileCard.title,
            sourceApp: multiFileCard.sourceApp,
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
            filePaths: filePaths,
            sizeBytes: 300,
            favorite: false,
            isRemote: false,
            tagIds: []
        )

        final class RequestGate: @unchecked Sendable {
            private let lock = NSLock()
            private var _count = 0
            private var firstCompletion: (@Sendable (PasteDetailViewModel?) -> Void)?

            func handleRequest(_ done: @escaping @Sendable (PasteDetailViewModel?) -> Void, detail: PasteDetailViewModel) {
                lock.lock()
                _count += 1
                let idx = _count
                if idx == 1 {
                    firstCompletion = done
                    lock.unlock()
                    return
                }
                lock.unlock()
                done(detail)
            }

            func completeFirst(with detail: PasteDetailViewModel?) {
                lock.lock()
                let cb = firstCompletion
                firstCompletion = nil
                lock.unlock()
                cb?(detail)
            }

            var count: Int {
                lock.lock()
                defer { lock.unlock() }
                return _count
            }
        }

        let gate = RequestGate()
        let localeStore = LocaleStore()
        let metrics = SearchWindowMetrics(searchWindowHeight: SearchWindowMetrics.defaultHeight)
        let theme = CrossPasteTheme.resolve(isDark: false, fontFamily: nil)
        let fillerCards: [PasteCardViewModel] = (1 ... 12).map { idx in
            PasteCardViewModel(
                id: Int64(2000 + idx),
                createdAtMs: 1_700_000_000_000 - Int64(idx),
                kind: .text,
                preview: "filler \(idx)",
                title: "Filler \(idx)",
                sourceApp: nil,
                sourceIconPath: nil,
                thumbnailPath: nil,
                colorArgb: nil,
                fileCount: nil,
                charCount: 8,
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
                sizeBytes: 8,
                favorite: false,
                isRemote: false,
                isLoading: false
            )
        }
        let allCards = [multiFileCard] + fillerCards

        let rootView = ScrollView(.horizontal) {
            LazyHStack(spacing: SearchWindowMetrics.padding) {
                ForEach(Array(allCards.enumerated()), id: \.element.id) { index, card in
                    PasteCardRowView(
                        card: card,
                        index: index,
                        metrics: metrics,
                        isSelected: false,
                        showTop9: false,
                        relativeTime: "now",
                        localeStore: localeStore,
                        onDoubleTap: {},
                        onCopy: {},
                        onPaste: { _ in },
                        onOpenDetail: {},
                        onToggleTag: { _ in },
                        onLoadDetailForDragAsync: { done in
                            if card.id == multiFileCard.id {
                                gate.handleRequest(done, detail: detail)
                            } else {
                                done(nil)
                            }
                        },
                        onDelete: {}
                    )
                }
            }
        }
        .environment(\.crossPasteTheme, theme)
        .environment(\.colorScheme, .light)

        let hosting = NSHostingView(rootView: rootView)
        hosting.frame = NSRect(x: 0, y: 0, width: 400, height: 320)
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 400, height: 320),
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        window.contentView = hosting
        window.orderFrontRegardless()
        defer { window.orderOut(nil) }

        window.layoutIfNeeded()
        hosting.layoutSubtreeIfNeeded()
        try await Task.sleep(for: .milliseconds(60))
        XCTAssertEqual(gate.count, 1)

        func findScrollView(in view: NSView) -> NSScrollView? {
            if let sv = view as? NSScrollView, let doc = sv.documentView, doc.bounds.width > sv.contentView.bounds.width + 1 {
                return sv
            }
            for child in view.subviews {
                if let found = findScrollView(in: child) { return found }
            }
            return nil
        }

        let scrollView = try XCTUnwrap(findScrollView(in: hosting))
        let clipView = scrollView.contentView

        // Scroll offscreen and back WHILE request 1 is still pending.
        clipView.scroll(to: NSPoint(x: 2400, y: 0))
        scrollView.reflectScrolledClipView(clipView)
        hosting.layoutSubtreeIfNeeded()
        try await Task.sleep(for: .milliseconds(60))

        clipView.scroll(to: NSPoint(x: 0, y: 0))
        scrollView.reflectScrolledClipView(clipView)
        hosting.layoutSubtreeIfNeeded()
        try await Task.sleep(for: .milliseconds(60))
        XCTAssertEqual(gate.count, 1, "Must keep in-flight deduplication while first request is pending")

        // Now create all 3 files and complete the first request with nil (simulating an incomplete
        // response arriving after reappearance).
        for url in fileURLs {
            try Data("ok".utf8).write(to: url)
        }
        gate.completeFirst(with: nil)

        for _ in 0..<20 where gate.count < 2 {
            try await Task.sleep(for: .milliseconds(20))
        }
        XCTAssertEqual(
            gate.count,
            2,
            "Incomplete delayed response after card reappeared must trigger one retry"
        )
    }

    func testCrossPasteGlyphPathShapeMatchesOriginalViewportTransform() {
        let geometry = CrossPasteGlyphMetrics.geometry
        XCTAssertEqual(geometry.strokeStartOffsets.count, geometry.strokes.count)

        var expectedOffset: CGFloat = 0
        for (idx, stroke) in geometry.strokes.enumerated() {
            XCTAssertEqual(geometry.strokeStartOffsets[idx], expectedOffset, accuracy: 0.001)
            expectedOffset += stroke.length
        }
        XCTAssertEqual(expectedOffset, geometry.totalLength, accuracy: 0.001)

        // Non-square rect exercises both aspect-fit centering and glyph offset scaling.
        let rect = CGRect(x: 0, y: 0, width: 200, height: 100)
        let transform = CrossPasteGlyphPathShape.viewportTransform(in: rect)
        let scale = 100.0 / CrossPasteGlyphMetrics.viewport
        let expectedOrigin = CGPoint(
            x: 50.0 + CrossPasteGlyphMetrics.glyphOffsetX * scale,
            y: CrossPasteGlyphMetrics.glyphOffsetY * scale
        )
        let transformedOrigin = CGPoint.zero.applying(transform)
        XCTAssertEqual(transformedOrigin.x, expectedOrigin.x, accuracy: 0.001)
        XCTAssertEqual(transformedOrigin.y, expectedOrigin.y, accuracy: 0.001)

        let zeroFraction = CrossPasteGlyphPathShape(sourcePath: geometry.strokes[0].path, fraction: 0)
        XCTAssertTrue(zeroFraction.path(in: rect).isEmpty)

        let fullFraction = CrossPasteGlyphPathShape(sourcePath: geometry.strokes[0].path, fraction: 1)
        XCTAssertFalse(fullFraction.path(in: rect).isEmpty)
        XCTAssertTrue(fullFraction.path(in: .zero).isEmpty)
    }

    @MainActor
    func testMemoryPressureReleaserRunsSafely() {
        MemoryPressureReleaser.relieveIdleMemory(deferAfterFlush: false)
    }

    @MainActor
    func testImageCacheCancellationSkipsQueuedDecodesAndPreservesSharedSingleflight() async throws {
        let tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("crosspaste-image-cancel-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tempDir) }

        // Generate several large PNGs so the 4-worker decode queue backs up long enough for
        // queued operations to be cancelled before starting.
        let largeImageData = try makeSolidPNGData(width: 1200, height: 1200)
        var largeURLs: [URL] = []
        for idx in 0 ..< 24 {
            let url = tempDir.appendingPathComponent("large_\(idx).png")
            try largeImageData.write(to: url)
            largeURLs.append(url)
        }
        let targetURL = tempDir.appendingPathComponent("visible_small.png")
        try makeSolidPNGData(width: 64, height: 64).write(to: targetURL)

        // 1. Synchronously enqueue 24 large decodes on the 4-worker OperationQueue, then revoke all
        // 24 tokens immediately so queued (unstarted) operations are cancelled before running.
        let cache = ImageCache()
        let tokens = largeURLs.compactMap { url in
            cache.loadImage(path: url.path, maxPixelSize: 256, transform: .none) { _ in }
        }
        XCTAssertEqual(tokens.count, largeURLs.count)
        for token in tokens {
            token.cancel()
        }

        let visibleImage = await cache.loadImage(path: targetURL.path, maxPixelSize: 64, transform: .none)
        XCTAssertNotNil(visibleImage)
        XCTAssertLessThan(
            cache.decodeCount,
            largeURLs.count,
            "Cancelling queued offscreen tokens must skip unstarted decodes in the bounded queue"
        )

        // 2. Async SwiftUI `.task` cancellation path: cancelling a Task waiting on `loadImage` must
        // resume cleanly with nil without hanging.
        let asyncCache = ImageCache()
        let asyncTask = Task {
            await asyncCache.loadImage(path: largeURLs[0].path, maxPixelSize: 256, transform: .none)
        }
        asyncTask.cancel()
        let cancelledResult = await asyncTask.value
        XCTAssertNil(cancelledResult)

        // 3. Singleflight preservation: cancelling one of two waiters on the same cache key must NOT
        // cancel the shared decode for the remaining active waiter.
        let sharedURL = tempDir.appendingPathComponent("shared.png")
        try largeImageData.write(to: sharedURL)
        let sharedCache = ImageCache()

        let expSecondWaiter = expectation(description: "remaining waiter receives decoded image")
        var secondResult: NSImage?
        let token1 = sharedCache.loadImage(path: sharedURL.path, maxPixelSize: 128, transform: .none) { _ in }
        let token2 = sharedCache.loadImage(path: sharedURL.path, maxPixelSize: 128, transform: .none) { img in
            secondResult = img
            expSecondWaiter.fulfill()
        }
        XCTAssertNotNil(token1)
        XCTAssertNotNil(token2)
        token1?.cancel()

        await fulfillment(of: [expSecondWaiter], timeout: 5.0)
        XCTAssertNotNil(secondResult, "Cancelling one waiter must not cancel a shared singleflight decode")
        XCTAssertEqual(sharedCache.decodeCount, 1)
    }

    @MainActor
    func testImageCacheRejoinsStartedDecodeAfterLastWaiterCancels() async throws {
        let tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("crosspaste-image-rejoin-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tempDir) }

        let imageURL = tempDir.appendingPathComponent("rejoin.png")
        try makeSolidPNGData(width: 128, height: 128).write(to: imageURL)

        let decodeStarted = DispatchSemaphore(value: 0)
        let allowDecodeFinish = DispatchSemaphore(value: 0)
        let cache = ImageCache(onDecodeStartForTesting: { _ in
            decodeStarted.signal()
            _ = allowDecodeFinish.wait(timeout: .now() + 5)
        })

        let firstToken = cache.loadImage(path: imageURL.path, maxPixelSize: 128, transform: .none) { _ in }
        XCTAssertNotNil(firstToken)
        XCTAssertEqual(
            decodeStarted.wait(timeout: .now() + 5),
            .success,
            "First decode should start on worker thread"
        )

        // Last waiter cancels AFTER decode has started; the running decode must remain inFlight so
        // a returning card rejoins it instead of launching a duplicate decode.
        firstToken?.cancel()

        let rejoinTask = Task {
            await cache.loadImage(path: imageURL.path, maxPixelSize: 128, transform: .none)
        }
        // Let the rejoin task attach to the running inFlight request before unblocking decode.
        try await Task.sleep(for: .milliseconds(30))
        allowDecodeFinish.signal()

        let image = await rejoinTask.value
        XCTAssertNotNil(image)
        XCTAssertEqual(
            cache.decodeCount,
            1,
            "Returning request for an already-started decode must rejoin instead of decoding twice"
        )
    }

    @MainActor
    func testImageCacheDeterministicLRUEvictsOldestThumbnailsByByteCostAndCount() async throws {
        let tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("crosspaste-lru-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tempDir) }

        // Each 128x128 RGBA image is ~64 KiB; budget 140 KiB fits at most 2 entries.
        let pngData = try makeSolidPNGData(width: 128, height: 128)
        let urls = try (0 ..< 3).map { idx -> URL in
            let url = tempDir.appendingPathComponent("tile_\(idx).png")
            try pngData.write(to: url)
            return url
        }

        let cache = ImageCache(thumbnailCountLimit: 8, maxSourceIconEntries: 4, thumbnailTotalCostLimit: 140 * 1024)
        let img0 = await cache.loadImage(path: urls[0].path, maxPixelSize: 128)
        let img1 = await cache.loadImage(path: urls[1].path, maxPixelSize: 128)
        XCTAssertNotNil(img0)
        XCTAssertNotNil(img1)
        XCTAssertEqual(cache.currentThumbnailEntryCount, 2)

        // Touch img0 so img1 becomes least-recently used.
        XCTAssertNotNil(cache.cachedImage(forPath: urls[0].path, maxPixelSize: 128))

        // Loading img2 must evict img1 while retaining img0 and staying under the byte budget.
        let img2 = await cache.loadImage(path: urls[2].path, maxPixelSize: 128)
        XCTAssertNotNil(img2)
        XCTAssertEqual(cache.currentThumbnailEntryCount, 2)
        XCTAssertLessThanOrEqual(cache.currentThumbnailTotalCostBytes, 140 * 1024)
        XCTAssertNotNil(cache.cachedImage(forPath: urls[0].path, maxPixelSize: 128))
        XCTAssertNil(cache.cachedImage(forPath: urls[1].path, maxPixelSize: 128))
        XCTAssertNotNil(cache.cachedImage(forPath: urls[2].path, maxPixelSize: 128))
    }

    @MainActor
    func testImageCacheCropsLongScreenshotTopSliceToVisibleHeight() async throws {
        let tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("crosspaste-longcrop-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tempDir) }

        let longURL = tempDir.appendingPathComponent("long_screenshot.png")
        try makeSolidPNGData(width: 200, height: 1200).write(to: longURL)

        let cache = ImageCache()
        let cropped = await cache.loadImage(
            path: longURL.path,
            maxPixelSize: 1200,
            transform: .none,
            maxCropHeightPx: 180
        )
        let image = try XCTUnwrap(cropped)
        let cg = try XCTUnwrap(image.cgImage(forProposedRect: nil, context: nil, hints: nil))
        XCTAssertEqual(cg.width, 200)
        XCTAssertEqual(cg.height, 180, "Long screenshot decode must materialize only the visible top slice")
    }

    func testSourceIconCropperMaterializeCroppedImageProducesStandaloneTightBitmap() throws {
        let pngData = try makeSolidPNGData(width: 256, height: 256)
        let source = try XCTUnwrap(CGImageSourceCreateWithData(pngData as CFData, nil))
        let original = try XCTUnwrap(CGImageSourceCreateImageAtIndex(source, 0, nil))
        let cropped = try XCTUnwrap(
            SourceIconCropper.materializeCroppedImage(original, rect: CGRect(x: 32, y: 32, width: 128, height: 128))
        )
        XCTAssertEqual(cropped.width, 128)
        XCTAssertEqual(cropped.height, 128)
        // Compact standalone bitmap should allocate bytesPerRow for ~128px width, not the 256px parent.
        XCTAssertLessThan(cropped.bytesPerRow * cropped.height, original.bytesPerRow * original.height / 2)
    }

    @MainActor
    func testCardScrollActivityTrackerDefersDuringFastFlingAndSkipsCancelledCards() async throws {
        let tracker = CardScrollActivityTracker(
            fastVelocityThresholdPtPerSec: 1000,
            idleSettleWindowNs: 120_000_000,
            pollSliceNs: 30_000_000
        )

        // Idle tracker returns immediately without suspending.
        let idleReady = await tracker.waitUntilReadyToLoad()
        XCTAssertTrue(idleReady)

        // Simulate rapid scroll (> 5000 pt/s).
        let now = DispatchTime.now().uptimeNanoseconds
        tracker.recordScrollOffset(0, nowNs: now)
        tracker.recordScrollOffset(400, nowNs: now + 20_000_000)
        XCTAssertTrue(tracker.isFastScrolling(nowNs: now + 30_000_000))

        // Task cancelled mid-fling returns false without proceeding to decode.
        let cancelledTask = Task { @MainActor in
            await tracker.waitUntilReadyToLoad()
        }
        cancelledTask.cancel()
        let result = await cancelledTask.value
        XCTAssertFalse(result)

        // Once the idle settle window passes, scrolling is no longer fast and loads proceed.
        XCTAssertFalse(tracker.isFastScrolling(nowNs: now + 200_000_000))
    }

    @MainActor
    func testIconColorExtractorCapsCacheEntriesAndSupportsTrim() async throws {
        let tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("crosspaste-colorcap-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tempDir) }

        let pngData = try makeSolidPNGData(width: 64, height: 64)
        let urls = try (0 ..< 4).map { idx -> URL in
            let url = tempDir.appendingPathComponent("icon_\(idx).png")
            try pngData.write(to: url)
            return url
        }

        let extractor = IconColorExtractor(maxEntries: 2)
        for url in urls {
            let exp = expectation(description: "extract \(url.lastPathComponent)")
            extractor.extractColorArgb(forPath: url.path) { _ in exp.fulfill() }
            await fulfillment(of: [exp], timeout: 5.0)
        }
        // Only the 2 most recently used icons should remain cached.
        XCTAssertTrue(extractor.cachedColorArgb(forPath: urls[0].path) == nil)
        XCTAssertTrue(extractor.cachedColorArgb(forPath: urls[1].path) == nil)
        XCTAssertTrue(extractor.cachedColorArgb(forPath: urls[2].path) != nil)
        XCTAssertTrue(extractor.cachedColorArgb(forPath: urls[3].path) != nil)

        extractor.trim(maxRetained: 1)
        XCTAssertTrue(extractor.cachedColorArgb(forPath: urls[2].path) == nil)
        XCTAssertTrue(extractor.cachedColorArgb(forPath: urls[3].path) != nil)
    }

    @MainActor
    func testHistoryStoreApplyNextPageFormatsOnlyAppendedRelativeTimes() {
        let store = HistoryStore(pageSize: 2)
        let baseMs: Int64 = 1_750_000_000_000
        func makeCard(id: Int64, offsetSec: Int64) -> PasteCardViewModel {
            PasteCardViewModel(
                id: id,
                createdAtMs: baseMs - offsetSec * 1_000,
                kind: .text,
                preview: "Item \(id)",
                title: "Item \(id)",
                sourceApp: nil,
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

        let page1 = [makeCard(id: 100, offsetSec: 10), makeCard(id: 99, offsetSec: 20)]
        store.applySnapshot(
            HistorySnapshot(
                revision: 1,
                queryGeneration: store.currentGeneration,
                items: page1,
                nextCursor: HistoryCursor(createdAtMs: page1[1].createdAtMs, id: page1[1].id),
                hasMore: true
            )
        )
        XCTAssertEqual(store.relativeTimeLabels.count, 2)
        XCTAssertFalse(store.relativeTimeLabel(for: 100).isEmpty)

        let page2 = [makeCard(id: 98, offsetSec: 30), makeCard(id: 97, offsetSec: 40)]
        store.applyNextPage(
            HistorySnapshot(
                revision: 1,
                queryGeneration: store.currentGeneration,
                items: page2,
                nextCursor: nil,
                hasMore: false
            ),
            expectedGeneration: store.currentGeneration,
            expectedRevision: 1,
            expectedCursor: HistoryCursor(createdAtMs: page1[1].createdAtMs, id: page1[1].id)
        )
        XCTAssertEqual(store.items.count, 4)
        XCTAssertEqual(store.relativeTimeLabels.count, 4)
        XCTAssertFalse(store.relativeTimeLabel(for: 98).isEmpty)
        XCTAssertFalse(store.relativeTimeLabel(for: 97).isEmpty)
    }

    @MainActor
    func testMultiFileDragURLPreloadStartsImmediatelyDuringFastScrollWithoutDeferral() throws {
        _ = NSApplication.shared
        let tracker = CardScrollActivityTracker(
            fastVelocityThresholdPtPerSec: 1000,
            idleSettleWindowNs: 2_000_000_000,
            pollSliceNs: 500_000_000
        )
        let now = DispatchTime.now().uptimeNanoseconds
        tracker.recordScrollOffset(0, nowNs: now)
        tracker.recordScrollOffset(800, nowNs: now + 10_000_000)
        XCTAssertTrue(tracker.isFastScrolling(nowNs: now + 20_000_000))

        let card = PasteCardViewModel(
            id: 4201,
            createdAtMs: 1_750_000_000_000,
            kind: .file,
            preview: "a.txt, b.txt",
            title: "Files",
            sourceApp: "Finder",
            sourceIconPath: nil,
            thumbnailPath: nil,
            colorArgb: nil,
            fileCount: 2,
            charCount: nil,
            urlTitle: nil,
            urlRaw: nil,
            primaryFileName: "a.txt",
            primaryFilePath: "/tmp/a.txt",
            externalFolderName: nil,
            isRefFiles: false,
            imageWidth: nil,
            imageHeight: nil,
            richBackgroundArgb: nil,
            richPreviewHtml: nil,
            richPreviewRtf: nil,
            sizeBytes: 128,
            favorite: false,
            isRemote: false,
            isLoading: false
        )

        var detailLoadCalls = 0
        let rootView = PasteCardRowView(
            card: card,
            index: 0,
            metrics: SearchWindowMetrics(),
            isSelected: false,
            showTop9: false,
            relativeTime: "now",
            onDoubleTap: {},
            onCopy: {},
            onPaste: { _ in },
            onOpenDetail: {},
            onToggleTag: { _ in },
            onLoadDetailForDragAsync: { done in
                detailLoadCalls += 1
                done(nil)
            },
            onDelete: {}
        )
        .environment(\.cardScrollActivity, tracker)

        let host = NSHostingView(rootView: rootView)
        host.frame = NSRect(x: 0, y: 0, width: 300, height: 300)
        let window = NSWindow(
            contentRect: host.frame,
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        window.contentView = host
        window.orderFrontRegardless()
        defer { window.orderOut(nil) }

        // Only wait 80 ms — far shorter than the 2s fast-scroll idleSettleWindowNs — to prove
        // multi-file drag URL preload started immediately without waiting for scroll settle.
        RunLoop.main.run(until: Date().addingTimeInterval(0.08))
        XCTAssertEqual(
            detailLoadCalls,
            1,
            "Multi-file drag URL preload must start immediately even while fast scrolling is active"
        )
    }

    @MainActor
    func testLongScreenshotTopSliceCropPreservesDisplayP3WideGamutColors() async throws {
        let p3 = try XCTUnwrap(CGColorSpace(name: CGColorSpace.displayP3))
        let width = 120
        let height = 480
        // Saturated Display P3 red [255, 0, 0] lies outside sRGB gamut; clipping to sRGB shifts it
        // to ~[234, 51, 35] when resampled in Display P3.
        let p3Ctx = try XCTUnwrap(CGContext(
            data: nil,
            width: width,
            height: height,
            bitsPerComponent: 8,
            bytesPerRow: width * 4,
            space: p3,
            bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
        ))
        p3Ctx.setFillColor(CGColor(colorSpace: p3, components: [1.0, 0.0, 0.0, 1.0])!)
        p3Ctx.fill(CGRect(x: 0, y: 0, width: width, height: height))
        let sourceImage = try XCTUnwrap(p3Ctx.makeImage())

        let tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("crosspaste-p3crop-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tempDir) }

        let p3URL = tempDir.appendingPathComponent("p3_long.png")
        let dest = try XCTUnwrap(CGImageDestinationCreateWithURL(p3URL as CFURL, "public.png" as CFString, 1, nil))
        CGImageDestinationAddImage(dest, sourceImage, nil)
        XCTAssertTrue(CGImageDestinationFinalize(dest))

        let cache = ImageCache()
        let loaded = await cache.loadImage(
            path: p3URL.path,
            maxPixelSize: 480,
            transform: .none,
            maxCropHeightPx: 120
        )
        let croppedNS = try XCTUnwrap(loaded)
        let croppedCG = try XCTUnwrap(croppedNS.cgImage(forProposedRect: nil, context: nil, hints: nil))
        XCTAssertEqual(croppedCG.width, 120)
        XCTAssertEqual(croppedCG.height, 120)

        var pixel = [UInt8](repeating: 0, count: 4)
        let sampleCtx = try XCTUnwrap(CGContext(
            data: &pixel,
            width: 1,
            height: 1,
            bitsPerComponent: 8,
            bytesPerRow: 4,
            space: p3,
            bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
        ))
        sampleCtx.draw(croppedCG, in: CGRect(x: 0, y: 0, width: 1, height: 1))

        XCTAssertGreaterThanOrEqual(pixel[0], 252, "Display P3 red channel must remain near 255 (got \(pixel))")
        XCTAssertLessThanOrEqual(pixel[1], 3, "Display P3 green channel must remain near 0 without sRGB gamut clipping (got \(pixel))")
        XCTAssertLessThanOrEqual(pixel[2], 3, "Display P3 blue channel must remain near 0 without sRGB gamut clipping (got \(pixel))")
    }

    private func makeSolidPNGData(width: Int, height: Int) throws -> Data {
        guard let rep = NSBitmapImageRep(
            bitmapDataPlanes: nil,
            pixelsWide: width,
            pixelsHigh: height,
            bitsPerSample: 8,
            samplesPerPixel: 4,
            hasAlpha: true,
            isPlanar: false,
            colorSpaceName: .deviceRGB,
            bytesPerRow: width * 4,
            bitsPerPixel: 32
        ) else {
            throw NSError(domain: "MemoryFootprintOptimizationTests", code: 1)
        }
        if let bytes = rep.bitmapData {
            memset(bytes, 0x80, width * height * 4)
        }
        guard let data = rep.representation(using: .png, properties: [:]) else {
            throw NSError(domain: "MemoryFootprintOptimizationTests", code: 2)
        }
        return data
    }
}
