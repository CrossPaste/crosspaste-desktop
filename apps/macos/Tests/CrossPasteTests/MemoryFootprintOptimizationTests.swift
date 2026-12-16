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
    func testWindowControllersInvokeHostReleaseIdleMemoryOnHiddenTeardown() async throws {
        _ = NSApplication.shared

        func makeStartedLifecycle(with probe: PastePanelProbeHost) async -> AppLifecycleController {
            let lifecycle = AppLifecycleController(hostFactory: { probe })
            await withCheckedContinuation { (continuation: CheckedContinuation<Void, Never>) in
                lifecycle.start { _ in
                    continuation.resume()
                }
            }
            return lifecycle
        }

        // 1. FloatingPanelController teardown invokes host.releaseIdleMemory() once.
        let searchProbe = PastePanelProbeHost()
        let searchLifecycle = await makeStartedLifecycle(with: searchProbe)
        let historyStore = HistoryStore(pageSize: 10)
        let panelController = FloatingPanelController(
            store: historyStore,
            lifecycle: searchLifecycle,
            idleTeardownDelaySeconds: 0.02
        )
        panelController.applyBottomDockedFrame(
            screenFrame: NSRect(x: 0, y: 0, width: 1440, height: 900),
            height: SearchWindowMetrics.defaultHeight
        )
        panelController.hidePanel(restoreFocus: false)
        for _ in 0..<25 where panelController.hasResidentPanel {
            try await Task.sleep(for: .milliseconds(20))
        }
        XCTAssertFalse(panelController.hasResidentPanel)
        XCTAssertEqual(
            searchProbe.releaseIdleMemoryCount,
            1,
            "FloatingPanelController idle teardown must invoke host.releaseIdleMemory() once"
        )

        // 2. MainWindowController teardown invokes host.releaseIdleMemory() once.
        let mainProbe = PastePanelProbeHost()
        let mainLifecycle = await makeStartedLifecycle(with: mainProbe)
        let localeStore = LocaleStore()
        let settingsStore = SettingsStore(localeStore: localeStore)
        let mainController = MainWindowController(
            localeStore: localeStore,
            settingsStore: settingsStore,
            lifecycle: mainLifecycle,
            idleTeardownDelaySeconds: 0.02
        )
        mainController.show(route: .settings)
        XCTAssertTrue(mainController.hasResidentWindow)
        mainController.hide()
        for _ in 0..<25 where mainController.hasResidentWindow {
            try await Task.sleep(for: .milliseconds(20))
        }
        XCTAssertFalse(mainController.hasResidentWindow)
        XCTAssertEqual(
            mainProbe.releaseIdleMemoryCount,
            1,
            "MainWindowController idle teardown must invoke host.releaseIdleMemory() once"
        )

        // 3. PastePanelWindowController list teardown invokes host.releaseIdleMemory() once.
        let pastePanelProbe = PastePanelProbeHost()
        let pastePanelLifecycle = await makeStartedLifecycle(with: pastePanelProbe)
        let pastePanelController = PastePanelWindowController(
            lifecycle: pastePanelLifecycle,
            localeStore: localeStore,
            notificationStore: NotificationStore(),
            fullscreenPollIntervalNanoseconds: 0,
            fullscreenProbe: { _, _ in false },
            listIdleTeardownDelaySeconds: 0.02
        )
        pastePanelController.showPanel()
        XCTAssertTrue(pastePanelController.hasResidentListWindow)
        pastePanelController.hidePanel()
        for _ in 0..<25 where pastePanelController.hasResidentListWindow {
            try await Task.sleep(for: .milliseconds(20))
        }
        XCTAssertFalse(pastePanelController.hasResidentListWindow)
        XCTAssertEqual(
            pastePanelProbe.releaseIdleMemoryCount,
            1,
            "PastePanelWindowController idle teardown must invoke host.releaseIdleMemory() once"
        )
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

    @MainActor
    func testLongScreenshotResolveStaticDecodeRequestPreservesRetinaWidthWithin2048CapAndBoundsExtremes() async throws {
        let tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("crosspaste-longplan-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tempDir) }

        // 1) Typical long screenshot (1080x4000) on 252x192 @2x (504x384 px) card:
        // scaled height 1867 <= 2048 -> full 504px Retina width and 504x504 cropped slice.
        let typicalURL = tempDir.appendingPathComponent("long_typical.png")
        try makeSolidPNGData(width: 1080, height: 4000).write(to: typicalURL)

        let typicalReq = SmartImageDisplayStrategy.default.resolveStaticDecodeRequest(
            sourcePixelSize: CGSize(width: 1080, height: 4000),
            containerSize: CGSize(width: 252, height: 192),
            displayScale: 2.0
        )
        XCTAssertEqual(typicalReq.maxPixelSize, 1867)
        XCTAssertEqual(typicalReq.maxCropHeightPx, 504)

        let cache = ImageCache()
        let typicalLoaded = await cache.loadImage(
            path: typicalURL.path,
            maxPixelSize: typicalReq.maxPixelSize,
            transform: .none,
            maxCropHeightPx: typicalReq.maxCropHeightPx
        )
        let typicalCG = try XCTUnwrap(
            try XCTUnwrap(typicalLoaded).cgImage(forProposedRect: nil, context: nil, hints: nil)
        )
        XCTAssertEqual(typicalCG.width, 504, "Typical long screenshot must preserve full 2x Retina card width")
        XCTAssertEqual(typicalCG.height, 504, "Long screenshot top slice must crop to plan.sliceHeight")

        // 2) Extreme 1000x8000 long screenshot stays bounded at <= 2048 px before ImageIO
        // so peak decode memory does not spike, while still materializing only the 504px top slice.
        let extremeURL = tempDir.appendingPathComponent("long_extreme.png")
        try makeSolidPNGData(width: 1000, height: 8000).write(to: extremeURL)

        let extremeReq = SmartImageDisplayStrategy.default.resolveStaticDecodeRequest(
            sourcePixelSize: CGSize(width: 1000, height: 8000),
            containerSize: CGSize(width: 252, height: 192),
            displayScale: 2.0
        )
        XCTAssertLessThanOrEqual(extremeReq.maxPixelSize, SmartImageDisplayStrategy.cardDecodeMaxCap)
        XCTAssertEqual(extremeReq.maxCropHeightPx, 504)

        let extremeLoaded = await cache.loadImage(
            path: extremeURL.path,
            maxPixelSize: extremeReq.maxPixelSize,
            transform: .none,
            maxCropHeightPx: extremeReq.maxCropHeightPx
        )
        let extremeCG = try XCTUnwrap(
            try XCTUnwrap(extremeLoaded).cgImage(forProposedRect: nil, context: nil, hints: nil)
        )
        XCTAssertLessThanOrEqual(extremeCG.width, 256)
        XCTAssertEqual(extremeCG.height, 504)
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
    func testRichTextPreviewCacheClampsLargeHtmlAndIgnoresPostTrimCompletions() async throws {
        // 60 lines of multi-span syntax-highlighted HTML (~15 KiB) should be clamped to card
        // preview bounds off the main thread instead of materializing hundreds of AttributedString runs.
        var html = "<div>"
        for line in 0 ..< 60 {
            html += "<p><span style=\"color:#569cd6;\">func</span> line_\(line)_payload_text()</p>"
        }
        html += "</div>"

        let cache = RichTextPreviewCache()
        let loaded = expectation(description: "Clamped HTML preview loaded")
        cache.loadAttributedString(
            cacheKey: "clamped-html",
            html: html,
            rtf: nil,
            fontSize: 14,
            defaultTextColorArgb: Int32(bitPattern: 0xFF11_1111)
        ) { attributed in
            guard let attributed else {
                XCTFail("Expected non-nil clamped HTML preview")
                loaded.fulfill()
                return
            }
            let lines = attributed.string.components(separatedBy: "\n")
            XCTAssertLessThanOrEqual(lines.count, RichTextPreviewCache.maxHtmlPreviewParagraphs)
            XCTAssertLessThanOrEqual(attributed.string.count, RichTextPreviewCache.maxHtmlPreviewChars)
            XCTAssertTrue(attributed.string.contains("line_0_payload_text"))
            XCTAssertFalse(attributed.string.contains("line_59_payload_text"))
            XCTAssertNotNil(cache.cachedAttributedString(key: "clamped-html"))
            loaded.fulfill()
        }
        await fulfillment(of: [loaded], timeout: 5.0)

        // Calling trim() while a load is in flight must prevent stale results from re-populating.
        cache.loadAttributedString(
            cacheKey: "post-trim-html",
            html: html,
            rtf: nil,
            fontSize: 14,
            defaultTextColorArgb: Int32(bitPattern: 0xFF11_1111)
        ) { _ in }
        cache.trim()
        try await Task.sleep(nanoseconds: 150_000_000)
        XCTAssertNil(cache.cachedAttributedString(key: "clamped-html"))
        XCTAssertNil(cache.cachedAttributedString(key: "post-trim-html"))
        XCTAssertNil(cache.cached(key: "post-trim-html"))
    }

    func testDisplayTextBoundsMatchesSharedLimitsAndGuardsHugeUrlsAndDetailText() {
        let limits = DisplayTextBounds.limits
        XCTAssertEqual(Int(limits.cardRichTextMaxLines), 12)
        XCTAssertEqual(Int(limits.cardRichTextMaxChars), 600)
        XCTAssertEqual(RtfPreviewTruncator.maxPreviewLines, Int(limits.cardRichTextMaxLines))
        XCTAssertEqual(RtfPreviewTruncator.maxPreviewChars, Int(limits.cardRichTextMaxChars))
        XCTAssertEqual(RichTextPreviewCache.maxHtmlPreviewParagraphs, Int(limits.cardRichTextMaxLines))
        XCTAssertEqual(RichTextPreviewCache.maxHtmlPreviewChars, Int(limits.cardRichTextMaxChars))
        XCTAssertEqual(Int(limits.detailTextPreviewMaxChars), 200_000)

        let hugeDetail = String(repeating: "a", count: Int(limits.detailTextPreviewMaxChars) + 500)
        let boundedDetail = DisplayTextBounds.boundedDetailText(hugeDetail)
        XCTAssertTrue(boundedDetail.wasTruncated)
        XCTAssertEqual(boundedDetail.text.count, Int(limits.detailTextPreviewMaxChars) + 1)
        XCTAssertTrue(boundedDetail.text.hasSuffix("…"))

        let hugeUrl = "https://example.com/start/\(String(repeating: "x", count: 100_000))/tail-segment"
        let formatted = UrlMiddleEllipsisFormatter().format(
            url: hugeUrl,
            maxLines: 2,
            availableWidth: 220,
            font: NSFont.systemFont(ofSize: 12)
        )
        XCTAssertTrue(formatted.hasPrefix("example.com/"))
        XCTAssertTrue(formatted.contains("…"))
        XCTAssertTrue(formatted.hasSuffix("tail-segment"))
        XCTAssertLessThanOrEqual(formatted.count, Int(limits.urlEllipsisMaxInputChars))

        // Local O(maxChars) Swift implementations must match Rust FFI 1:1 on scalar, emoji, and NUL cases.
        let samples: [(String, Int)] = [
            ("", 0),
            ("abc", 0),
            ("hello", 10),
            ("你好世界", 4),
            ("你好世界!", 4),
            ("😀😀😀", 2),
            ("a\0b\0cdef", 4),
            ("a\0b", 10),
            ("a\0\u{0301}bc", 10),
            ("a\0\u{0301}bcdef", 4),
        ]
        for (sample, cap) in samples {
            let local = DisplayTextBounds.sanitizeBounded(sample, maxChars: cap)
            XCTAssertEqual(
                local,
                CrossPasteFFI.sanitizeBoundedDisplayText(input: sample, maxChars: UInt32(cap)),
                "Mismatch for sample=\(sample.debugDescription) cap=\(cap)"
            )
            XCTAssertFalse(local.text.unicodeScalars.contains("\0"))
        }
        let urlSamples: [(String, Int)] = [
            ("example.com/short", 64),
            ("example.com/a\0b/tail", 64),
            ("example.com/a\0\u{0301}b/tail", 64),
            ("example.com/start/\(String(repeating: "😀", count: 40))/end\0tail", 24),
            ("example.com/start/\(String(repeating: "x", count: 40))/end\0\u{0301}tail", 24),
            ("abcdef", 4),
            ("abcdef", 3),
            ("abcdef", 0),
        ]
        for (sample, cap) in urlSamples {
            let local = DisplayTextBounds.clampUrlInputForEllipsis(sample, maxChars: cap)
            XCTAssertEqual(
                local,
                CrossPasteFFI.clampUrlInputForEllipsis(url: sample, maxChars: UInt32(cap)),
                "URL clamp mismatch for sample=\(sample.debugDescription) cap=\(cap)"
            )
            XCTAssertFalse(local.unicodeScalars.contains("\0"))
        }

        // Combining mark right after the first "://" must not skip the real host to a query URL.
        let combiningSchemeUrl = "https://\u{0301}example.com/?next=https://example.org/b"
        let expectedStripped = CrossPasteFFI.clampUrlInputForEllipsis(
            url: CrossPasteFFI.removeUrlScheme(url: combiningSchemeUrl),
            maxChars: limits.urlEllipsisMaxInputChars
        )
        let localStripped = DisplayTextBounds.stripUrlSchemeAndClampForEllipsis(combiningSchemeUrl)
        XCTAssertEqual(localStripped, expectedStripped)
        XCTAssertTrue(localStripped.hasPrefix("\u{0301}example.com/"))
    }

    func testImageCacheDefaultBudgetsPreventSourceIconThrashing() {
        XCTAssertGreaterThanOrEqual(
            ImageCache.defaultMaxSourceIconEntries,
            96,
            "Source icon LRU must comfortably hold typical multi-app histories without eviction thrashing"
        )
        XCTAssertGreaterThanOrEqual(ImageCache.maxConcurrentImageDecodes, 4)
        XCTAssertGreaterThanOrEqual(ImageCache.defaultThumbnailCountLimit, 48)
    }

    @MainActor
    func testVisibleVideoCardRetainsThumbnailAcrossCacheEvictionAndReleasesOnDisappear() {
        _ = NSApplication.shared
        let videoPath = "/tmp/crosspaste-video-pin-\(UUID().uuidString).mp4"
        let thumb = NSImage(size: NSSize(width: 64, height: 64))
        VideoThumbnailCache.shared.storeForTesting(thumb, forPath: videoPath)
        defer { VideoThumbnailCache.shared.trim() }

        let card = PasteCardViewModel(
            id: 9901,
            createdAtMs: 1_750_000_000_000,
            kind: .file,
            preview: "clip.mp4",
            title: "clip.mp4",
            sourceApp: "Finder",
            sourceIconPath: nil,
            thumbnailPath: nil,
            colorArgb: nil,
            fileCount: 1,
            charCount: nil,
            urlTitle: nil,
            urlRaw: nil,
            primaryFileName: "clip.mp4",
            primaryFilePath: videoPath,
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

        final class ToggleModel: ObservableObject {
            @Published var isVisible = true
            @Published var isSelected = false
        }
        struct HostWrapper: View {
            @ObservedObject var model: ToggleModel
            let card: PasteCardViewModel
            var body: some View {
                Group {
                    if model.isVisible {
                        PasteCardRowView(
                            card: card,
                            index: 0,
                            metrics: SearchWindowMetrics(),
                            isSelected: model.isSelected,
                            showTop9: false,
                            relativeTime: "now",
                            onDoubleTap: {},
                            onCopy: {},
                            onPaste: { _ in },
                            onOpenDetail: {},
                            onToggleTag: { _ in },
                            onDelete: {}
                        )
                    } else {
                        Color.clear
                    }
                }
            }
        }

        let initialLoads = VideoThumbnailCache.shared.loadRequestCountForTesting
        let model = ToggleModel()
        let host = NSHostingView(rootView: HostWrapper(model: model, card: card))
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

        RunLoop.main.run(until: Date().addingTimeInterval(0.08))
        XCTAssertEqual(
            VideoThumbnailCache.shared.loadRequestCountForTesting,
            initialLoads,
            "Cached video thumbnail should resolve without triggering a new background generation"
        )

        // Evict shared cache while card remains visible and force redraws: the visible card retains
        // its thumbnail and never enters a regeneration/eviction loop.
        VideoThumbnailCache.shared.trim()
        for toggle in [true, false, true] {
            model.isSelected = toggle
            RunLoop.main.run(until: Date().addingTimeInterval(0.03))
        }
        XCTAssertEqual(
            VideoThumbnailCache.shared.loadRequestCountForTesting,
            initialLoads,
            "Visible video card must not repeatedly regenerate thumbnails after shared cache eviction"
        )

        // Disappear clears the per-card thumbnail reference, so reappearing with an empty cache
        // triggers a fresh thumbnail load.
        model.isVisible = false
        RunLoop.main.run(until: Date().addingTimeInterval(0.05))
        model.isVisible = true
        RunLoop.main.run(until: Date().addingTimeInterval(0.08))
        XCTAssertGreaterThan(
            VideoThumbnailCache.shared.loadRequestCountForTesting,
            initialLoads,
            "Reappearing after disappear with an evicted cache must trigger a fresh thumbnail load"
        )
    }

    @MainActor
    func testVisibleStaticImageRetainsBitmapAcrossCacheEvictionAndClearsOnDisappear() throws {
        _ = NSApplication.shared
        let tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("crosspaste-visible-img-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tempDir) }

        let imageURL = tempDir.appendingPathComponent("sample.png")
        try makeSolidPNGData(width: 128, height: 128).write(to: imageURL)
        ImageCache.shared.trimTransientCaches()
        defer { ImageCache.shared.trimTransientCaches() }

        final class ToggleModel: ObservableObject {
            @Published var isVisible = true
            @Published var selectionTick = 0
        }
        struct HostWrapper: View {
            @ObservedObject var model: ToggleModel
            let path: String
            var body: some View {
                Group {
                    if model.isVisible {
                        StaticImageSidePreviewView(
                            path: path,
                            sourcePixelSize: CGSize(width: 128, height: 128),
                            containerSize: CGSize(width: 200, height: 200),
                            displayScale: 2.0
                        )
                        .overlay(
                            Rectangle()
                                .strokeBorder(model.selectionTick.isMultiple(of: 2) ? Color.blue : Color.clear)
                        )
                    } else {
                        Color.clear
                    }
                }
            }
        }

        let startDecodes = ImageCache.shared.decodeCount
        let model = ToggleModel()
        let host = NSHostingView(rootView: HostWrapper(model: model, path: imageURL.path))
        host.frame = NSRect(x: 0, y: 0, width: 220, height: 220)
        let window = NSWindow(
            contentRect: host.frame,
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        window.contentView = host
        window.orderFrontRegardless()
        defer { window.orderOut(nil) }

        let waitDeadline = Date().addingTimeInterval(3.0)
        while ImageCache.shared.decodeCount == startDecodes && Date() < waitDeadline {
            RunLoop.main.run(until: Date().addingTimeInterval(0.02))
        }
        RunLoop.main.run(until: Date().addingTimeInterval(0.05))
        let afterInitialDecode = ImageCache.shared.decodeCount
        XCTAssertEqual(afterInitialDecode, startDecodes + 1)

        // Evict shared ImageCache while the preview stays visible and trigger selection redraws:
        // VisibleImageBox keeps displaying the resolved bitmap with 0 redundant decodes.
        ImageCache.shared.trimTransientCaches()
        for tick in 1 ... 5 {
            model.selectionTick = tick
            RunLoop.main.run(until: Date().addingTimeInterval(0.03))
        }
        XCTAssertEqual(
            ImageCache.shared.decodeCount,
            afterInitialDecode,
            "Visible static image must not re-decode on redraws after shared cache eviction"
        )

        // Hiding clears VisibleImageBox without mutating @State; reappearing with an evicted cache
        // decodes fresh cleanly.
        model.isVisible = false
        RunLoop.main.run(until: Date().addingTimeInterval(0.05))
        model.isVisible = true
        let reloadDeadline = Date().addingTimeInterval(3.0)
        while ImageCache.shared.decodeCount == afterInitialDecode && Date() < reloadDeadline {
            RunLoop.main.run(until: Date().addingTimeInterval(0.02))
        }
        XCTAssertEqual(
            ImageCache.shared.decodeCount,
            afterInitialDecode + 1,
            "Reappearing after disappear with an evicted cache must decode fresh"
        )
    }

    @MainActor
    func testVisibleMultiFileIconsSurviveCacheEvictionAndReleaseOnDisappear() throws {
        _ = NSApplication.shared
        let tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("crosspaste-visible-fileicons-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tempDir) }

        // Build a bright red custom file icon so it is unmistakably distinguishable from the
        // generic neutral UTType.data placeholder icon.
        let customIcon = NSImage(size: NSSize(width: 128, height: 128))
        customIcon.lockFocus()
        NSColor(srgbRed: 0.95, green: 0.12, blue: 0.12, alpha: 1.0).setFill()
        NSRect(x: 0, y: 0, width: 128, height: 128).fill()
        customIcon.unlockFocus()

        let groupCount = 8
        let filesPerGroup = 3
        let iconSize: CGFloat = 120 // 240x240x4 ~= 230 KiB each; 24 icons ~= 5.5 MiB > 2 MiB cache budget
        var groups: [[String]] = []
        for g in 0 ..< groupCount {
            var paths: [String] = []
            for f in 0 ..< filesPerGroup {
                let url = tempDir.appendingPathComponent("group\(g)_file\(f).bin")
                try Data("payload-\(g)-\(f)".utf8).write(to: url)
                XCTAssertTrue(NSWorkspace.shared.setIcon(customIcon, forFile: url.path, options: []))
                paths.append(url.path)
            }
            groups.append(paths)
        }

        FileIconCache.shared.trim()
        defer { FileIconCache.shared.trim() }

        final class ToggleModel: ObservableObject {
            @Published var isVisible = true
            @Published var selectionTick = 0
        }
        struct HostWrapper: View {
            @ObservedObject var model: ToggleModel
            let groups: [[String]]
            let iconSize: CGFloat

            var body: some View {
                Group {
                    if model.isVisible {
                        HStack(spacing: 12) {
                            ForEach(Array(groups.enumerated()), id: \.offset) { _, paths in
                                NativeMultiFileIconView(
                                    filePaths: paths,
                                    fileCount: paths.count,
                                    size: iconSize
                                )
                                .frame(width: 140, height: 140)
                                .background(Color.white)
                                .overlay(
                                    Rectangle()
                                        .strokeBorder(model.selectionTick.isMultiple(of: 2) ? Color.blue : Color.clear)
                                )
                            }
                        }
                        .padding(8)
                        .background(Color.white)
                    } else {
                        Color.white
                    }
                }
            }
        }

        let startLoads = FileIconCache.shared.loadRequestCountForTesting
        let model = ToggleModel()
        let host = NSHostingView(rootView: HostWrapper(model: model, groups: groups, iconSize: iconSize))
        let totalWidth = CGFloat(groupCount) * 152 + 16
        host.frame = NSRect(x: 0, y: 0, width: totalWidth, height: 160)
        let window = NSWindow(
            contentRect: host.frame,
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        window.contentView = host
        window.orderFrontRegardless()
        defer { window.orderOut(nil) }

        let expectedTotalIcons = groupCount * filesPerGroup
        let loadDeadline = Date().addingTimeInterval(5.0)
        while FileIconCache.shared.loadRequestCountForTesting < startLoads + expectedTotalIcons && Date() < loadDeadline {
            RunLoop.main.run(until: Date().addingTimeInterval(0.02))
        }
        // Allow async main-actor callbacks and SwiftUI display pass to complete.
        RunLoop.main.run(until: Date().addingTimeInterval(0.25))

        let afterInitialLoads = FileIconCache.shared.loadRequestCountForTesting
        XCTAssertEqual(afterInitialLoads, startLoads + expectedTotalIcons)

        func assertAllGroupsRenderCustomRedIcon(context: String) throws {
            host.layoutSubtreeIfNeeded()
            let rep = try XCTUnwrap(host.bitmapImageRepForCachingDisplay(in: host.bounds))
            host.cacheDisplay(in: host.bounds, to: rep)
            let scaleX = CGFloat(rep.pixelsWide) / max(host.bounds.width, 1)
            let scaleY = CGFloat(rep.pixelsHigh) / max(host.bounds.height, 1)

            for g in 0 ..< groupCount {
                let slotCenterX = Int((8.0 + CGFloat(g) * 152.0 + 70.0) * scaleX)
                let slotCenterY = Int((80.0) * scaleY)
                var foundRed = false
                for dy in stride(from: -24, through: 24, by: 4) {
                    for dx in stride(from: -24, through: 24, by: 4) {
                        let px = min(max(slotCenterX + dx, 0), rep.pixelsWide - 1)
                        let py = min(max(slotCenterY + dy, 0), rep.pixelsHigh - 1)
                        if let color = rep.colorAt(x: px, y: py)?.usingColorSpace(.sRGB),
                           color.redComponent > 0.75,
                           color.greenComponent < 0.35,
                           color.blueComponent < 0.35
                        {
                            foundRed = true
                            break
                        }
                    }
                    if foundRed { break }
                }
                XCTAssertTrue(
                    foundRed,
                    "Group \(g) fell back to generic placeholder instead of custom native icon (\(context))"
                )
            }
        }

        try assertAllGroupsRenderCustomRedIcon(context: "after initial load exceeding 2 MiB cache budget")

        // Evict shared FileIconCache completely while visible and trigger redraws:
        // VisibleImageBox must keep all 8 groups showing their custom native icons with 0 reloads.
        FileIconCache.shared.trim()
        for tick in 1 ... 5 {
            model.selectionTick = tick
            RunLoop.main.run(until: Date().addingTimeInterval(0.03))
        }
        XCTAssertEqual(
            FileIconCache.shared.loadRequestCountForTesting,
            afterInitialLoads,
            "Visible multi-file icons must not re-request FileIconCache on redraws after cache eviction"
        )
        try assertAllGroupsRenderCustomRedIcon(context: "after explicit cache trim and selection redraws")

        // Hiding releases VisibleImageBox pins; reappearing with an evicted cache reloads fresh.
        model.isVisible = false
        RunLoop.main.run(until: Date().addingTimeInterval(0.08))
        FileIconCache.shared.trim()
        model.isVisible = true
        let reloadDeadline = Date().addingTimeInterval(5.0)
        while FileIconCache.shared.loadRequestCountForTesting < afterInitialLoads + expectedTotalIcons && Date() < reloadDeadline {
            RunLoop.main.run(until: Date().addingTimeInterval(0.02))
        }
        XCTAssertEqual(
            FileIconCache.shared.loadRequestCountForTesting,
            afterInitialLoads + expectedTotalIcons,
            "Reappearing after disappear with an evicted cache must reload all file icons fresh"
        )
    }

    @MainActor
    func testOffscreenLazyHStackStaticImagesReleaseEvictedBitmapsAcrossParentUpdates() throws {
        _ = NSApplication.shared
        let tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("crosspaste-offscreen-lazy-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tempDir) }

        let cardCount = 18
        var imagePaths: [String] = []
        for idx in 0 ..< cardCount {
            let url = tempDir.appendingPathComponent("card_\(idx).png")
            try makeSolidPNGData(width: 160, height: 160).write(to: url)
            imagePaths.append(url.path)
        }

        ImageCache.shared.trimTransientCaches()
        defer { ImageCache.shared.trimTransientCaches() }

        final class WeakBox {
            weak var image: NSImage?
            init(_ image: NSImage) { self.image = image }
        }
        final class Tracker {
            var weakRefs: [Int: WeakBox] = [:]
        }
        final class ScrollModel: ObservableObject {
            @Published var parentTick = 0
        }
        struct StripView: View {
            @ObservedObject var model: ScrollModel
            let paths: [String]
            let tracker: Tracker

            var body: some View {
                ScrollView(.horizontal) {
                    LazyHStack(spacing: 12) {
                        ForEach(Array(paths.enumerated()), id: \.offset) { idx, path in
                            StaticImageSidePreviewView(
                                path: path,
                                sourcePixelSize: CGSize(width: 160, height: 160),
                                containerSize: CGSize(width: 200, height: 180),
                                displayScale: 2.0,
                                onImageResolved: { image in
                                    tracker.weakRefs[idx] = WeakBox(image)
                                }
                            )
                            .overlay(
                                Rectangle()
                                    .strokeBorder(model.parentTick.isMultiple(of: 2) ? Color.blue : Color.clear)
                            )
                        }
                    }
                    .padding(.horizontal, 8)
                }
            }
        }

        func findScrollView(in view: NSView) -> NSScrollView? {
            if let sv = view as? NSScrollView, let doc = sv.documentView, doc.bounds.width > sv.contentView.bounds.width + 1 {
                return sv
            }
            for child in view.subviews {
                if let found = findScrollView(in: child) { return found }
            }
            return nil
        }

        let tracker = Tracker()
        let model = ScrollModel()
        let host = NSHostingView(rootView: StripView(model: model, paths: imagePaths, tracker: tracker))
        host.frame = NSRect(x: 0, y: 0, width: 460, height: 200)
        let window = NSWindow(
            contentRect: host.frame,
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        window.contentView = host
        window.orderFrontRegardless()
        defer { window.orderOut(nil) }

        window.layoutIfNeeded()
        host.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.25))

        let scrollView = try XCTUnwrap(findScrollView(in: host))
        let clipView = scrollView.contentView

        // Scroll 6 times across the LazyHStack, triggering parent state updates after every step
        // while earlier cards are off-screen yet still present in ImageCache.
        for step in 1 ... 6 {
            let targetX = CGFloat(step) * 420.0
            clipView.scroll(to: NSPoint(x: targetX, y: 0))
            scrollView.reflectScrolledClipView(clipView)
            host.layoutSubtreeIfNeeded()
            RunLoop.main.run(until: Date().addingTimeInterval(0.15))

            model.parentTick += 1
            host.layoutSubtreeIfNeeded()
            RunLoop.main.run(until: Date().addingTimeInterval(0.08))
        }

        // Verify early cards were loaded when they were on-screen.
        let earlyLoadedIndices = (0 ..< 6).filter { tracker.weakRefs[$0] != nil }
        XCTAssertGreaterThanOrEqual(
            earlyLoadedIndices.count,
            4,
            "Expected early cards to have decoded before scrolling away"
        )

        // Now evict shared ImageCache and trigger parent updates while scrolled far past early cards.
        let decodesBeforeEvictionRedraws = ImageCache.shared.decodeCount
        ImageCache.shared.trimTransientCaches()
        for _ in 0 ..< 4 {
            autoreleasepool {
                model.parentTick += 1
                host.layoutSubtreeIfNeeded()
                RunLoop.main.run(until: Date().addingTimeInterval(0.05))
            }
        }

        // Visible cards at the current scroll position must not re-decode after eviction, and
        // off-screen cards must not trigger spurious decodes when parent state updates.
        XCTAssertEqual(
            ImageCache.shared.decodeCount,
            decodesBeforeEvictionRedraws,
            "Neither visible cards nor off-screen cards should trigger decodes on parent updates after eviction"
        )

        // Early off-screen cards must have released their evicted bitmaps instead of re-pinning
        // them in VisibleImageBox during off-screen LazyHStack re-evaluations.
        let retainedEarlyCount = earlyLoadedIndices.filter { tracker.weakRefs[$0]?.image != nil }.count
        XCTAssertEqual(
            retainedEarlyCount,
            0,
            "Off-screen LazyHStack cards must release evicted bitmaps instead of re-pinning them on parent updates"
        )
    }

    @MainActor
    func testFloatingPanelDefaultHideTearsDownImmediatelyAndResetSearchSkipsScrollAnimation() async throws {
        _ = NSApplication.shared
        XCTAssertEqual(FloatingPanelController.defaultIdleTeardownDelaySeconds, 0)

        let store = HistoryStore(pageSize: 10)
        let lifecycle = AppLifecycleController()
        let controller = FloatingPanelController(store: store, lifecycle: lifecycle)

        controller.applyBottomDockedFrame(
            screenFrame: NSRect(x: 0, y: 0, width: 1440, height: 900),
            height: SearchWindowMetrics.defaultHeight
        )
        store.applySnapshot(
            HistorySnapshot(
                revision: 1,
                queryGeneration: store.currentGeneration,
                items: [
                    PasteCardViewModel(
                        id: 901,
                        createdAtMs: 1_750_000_000_000,
                        kind: .text,
                        preview: "immediate teardown",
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
                    )
                ],
                nextCursor: nil,
                hasMore: false
            )
        )
        XCTAssertTrue(controller.hasResidentPanel)
        XCTAssertEqual(store.items.count, 1)

        // Closing with default delay=0 must tear down on the next main-actor turn without waiting 15s.
        controller.hidePanel(restoreFocus: false)
        try await Task.sleep(for: .milliseconds(50))
        XCTAssertFalse(controller.hasResidentPanel, "Default hidePanel must tear down immediately without delay")
        XCTAssertTrue(store.items.isEmpty, "Immediate teardown must release rendered card items")

        // Verify resetSearch uses non-animated scroll-to-top while explicit scrollToStart animates.
        let tokenBefore = store.scrollToTopToken
        store.scrollToStart()
        XCTAssertEqual(store.scrollToTopToken, tokenBefore + 1)
        XCTAssertTrue(store.scrollToTopAnimated, "Explicit scrollToStart button should animate")

        store.resetSearch()
        XCTAssertEqual(store.scrollToTopToken, tokenBefore + 2)
        XCTAssertFalse(store.scrollToTopAnimated, "Panel reopen resetSearch must jump to start without animation")
    }

    func testVirtualizedCardStripGeometryLTRAndRTL() {
        let geometry = VirtualizedCardStripGeometry(cardSize: 260, spacing: 12)
        XCTAssertEqual(geometry.stride, 272)
        XCTAssertEqual(geometry.contentWidth(itemCount: 0, hasMore: false), 0)
        XCTAssertEqual(geometry.contentWidth(itemCount: 10, hasMore: false), 12 + 10 * 272)
        XCTAssertEqual(geometry.contentWidth(itemCount: 10, hasMore: true), 12 + 11 * 272)

        // LTR card positions and visible window.
        XCTAssertEqual(geometry.cardOriginX(at: 0, itemCount: 100, hasMore: false, viewportWidth: 1200, isRightToLeft: false), 12)
        XCTAssertEqual(geometry.cardOriginX(at: 1, itemCount: 100, hasMore: false, viewportWidth: 1200, isRightToLeft: false), 284)
        let ltrStart = geometry.visibleIndexRange(
            offsetX: 0,
            viewportWidth: 1200,
            itemCount: 100,
            hasMore: false,
            isRightToLeft: false,
            overscan: 2
        )
        XCTAssertEqual(ltrStart, 0 ..< 7)

        let ltrMiddle = geometry.visibleIndexRange(
            offsetX: 13_600,
            viewportWidth: 1200,
            itemCount: 100,
            hasMore: false,
            isRightToLeft: false,
            overscan: 2
        )
        XCTAssertEqual(ltrMiddle.lowerBound, 47)
        XCTAssertEqual(ltrMiddle.upperBound, 57)

        // RTL leading item (index 0) sits flush to the right edge with leading spacing.
        let total = geometry.contentWidth(itemCount: 100, hasMore: false)
        XCTAssertEqual(
            geometry.cardOriginX(at: 0, itemCount: 100, hasMore: false, viewportWidth: 1200, isRightToLeft: true),
            total - 12 - 260
        )
        let rtlStart = geometry.visibleIndexRange(
            offsetX: total - 1200,
            viewportWidth: 1200,
            itemCount: 100,
            hasMore: false,
            isRightToLeft: true,
            overscan: 2
        )
        XCTAssertEqual(rtlStart, 0 ..< 7)

        // Core default overscan and unified 1-viewport pagination rule across LTR & RTL.
        XCTAssertEqual(VirtualizedCardStripGeometry.defaultOverscanCards, 2)
        let totalWithMore = geometry.contentWidth(itemCount: 100, hasMore: true)
        let maxScroll = totalWithMore - 1200
        XCTAssertFalse(
            geometry.shouldTriggerPagination(
                offsetX: 0,
                viewportWidth: 1200,
                itemCount: 100,
                hasMore: true,
                isRightToLeft: false
            )
        )
        XCTAssertTrue(
            geometry.shouldTriggerPagination(
                offsetX: maxScroll - 1200,
                viewportWidth: 1200,
                itemCount: 100,
                hasMore: true,
                isRightToLeft: false
            )
        )
        XCTAssertFalse(
            geometry.shouldTriggerPagination(
                offsetX: maxScroll,
                viewportWidth: 1200,
                itemCount: 100,
                hasMore: true,
                isRightToLeft: true
            )
        )
        XCTAssertTrue(
            geometry.shouldTriggerPagination(
                offsetX: 1200,
                viewportWidth: 1200,
                itemCount: 100,
                hasMore: true,
                isRightToLeft: true
            )
        )
        XCTAssertFalse(
            geometry.shouldTriggerPagination(
                offsetX: maxScroll,
                viewportWidth: 1200,
                itemCount: 100,
                hasMore: false,
                isRightToLeft: false
            )
        )
    }

    @MainActor
    func testVirtualizedHorizontalCardStripBoundsLiveCellsAcross200ItemsScroll() throws {
        _ = NSApplication.shared
        let store = HistoryStore(pageSize: 200)
        let baseMs: Int64 = 1_750_000_000_000
        let cards = (0 ..< 200).map { idx in
            PasteCardViewModel(
                id: Int64(idx + 1),
                createdAtMs: baseMs - Int64(idx) * 1_000,
                kind: .text,
                preview: "Virtualized clipboard item #\(idx)",
                title: "Item \(idx)",
                sourceApp: "Notes",
                sourceIconPath: nil,
                thumbnailPath: nil,
                colorArgb: nil,
                fileCount: nil,
                charCount: 32,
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
                sizeBytes: 32,
                favorite: false,
                isRemote: false,
                isLoading: false
            )
        }
        store.applySnapshot(
            HistorySnapshot(
                revision: 1,
                queryGeneration: store.currentGeneration,
                items: cards,
                nextCursor: nil,
                hasMore: false
            )
        )

        let rootView = HistoryPanelView(
            store: store,
            focusToken: 1,
            onSelectPaste: { _, _ in },
            onClose: {}
        )
        let host = NSHostingView(rootView: rootView)
        host.frame = NSRect(x: 0, y: 0, width: 1200, height: SearchWindowMetrics.defaultHeight)
        let window = NSWindow(
            contentRect: host.frame,
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        window.contentView = host
        window.orderFrontRegardless()
        defer { window.orderOut(nil) }

        window.layoutIfNeeded()
        host.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.08))

        func findVirtualizedScrollView(in view: NSView) -> VirtualizedCardScrollView? {
            if let sv = view as? VirtualizedCardScrollView { return sv }
            for child in view.subviews {
                if let found = findVirtualizedScrollView(in: child) { return found }
            }
            return nil
        }

        let scrollView = try XCTUnwrap(findVirtualizedScrollView(in: host))
        let documentView = try XCTUnwrap(scrollView.documentView)
        let clipView = scrollView.contentView
        let maxOffset = max(0, documentView.bounds.width - clipView.bounds.width)
        XCTAssertGreaterThan(maxOffset, 30_000, "200 cards must span full horizontal content width")

        XCTAssertGreaterThan(scrollView.activeCellCountForTesting, 0)
        XCTAssertLessThanOrEqual(
            scrollView.activeCellCountForTesting,
            12,
            "Initial viewport must materialize only visible + overscan cards"
        )

        // Scroll across all 200 items in 20 jumps and verify active + recycled cell counts stay O(1).
        for step in 1 ... 20 {
            let targetX = maxOffset * CGFloat(step) / 20.0
            clipView.scroll(to: NSPoint(x: targetX, y: 0))
            scrollView.reflectScrolledClipView(clipView)
            RunLoop.main.run(until: Date().addingTimeInterval(0.02))

            XCTAssertGreaterThan(scrollView.activeCellCountForTesting, 0)
            XCTAssertLessThanOrEqual(
                scrollView.activeCellCountForTesting,
                12,
                "Active cell count must remain O(1) at scroll step \(step) (got \(scrollView.activeCellCountForTesting))"
            )
            XCTAssertLessThanOrEqual(
                scrollView.recycledPoolCountForTesting,
                4,
                "Recycled cell pool must remain capped at 4"
            )
        }

        // Instant resetSearch must snap back to leading edge (x == 0) without animation.
        store.resetSearch()
        RunLoop.main.run(until: Date().addingTimeInterval(0.05))
        XCTAssertEqual(clipView.bounds.origin.x, 0, accuracy: 1.0)
        XCTAssertLessThanOrEqual(scrollView.activeCellCountForTesting, 12)
    }

    @MainActor
    func testFloatingPanelHideWhileSheetAttachedReschedulesTeardownOnSheetEnd() async throws {
        _ = NSApplication.shared
        let store = HistoryStore(pageSize: 10)
        let lifecycle = AppLifecycleController()
        let controller = FloatingPanelController(store: store, lifecycle: lifecycle)

        let windowsBefore = Set(NSApp.windows.map(ObjectIdentifier.init))
        controller.applyBottomDockedFrame(
            screenFrame: NSRect(x: 0, y: 0, width: 1440, height: 900),
            height: SearchWindowMetrics.defaultHeight
        )
        let panel = try XCTUnwrap(
            NSApp.windows.compactMap { $0 as? CrossPastePanel }
                .first { !windowsBefore.contains(ObjectIdentifier($0)) }
        )
        panel.orderFrontRegardless()

        store.applySnapshot(
            HistorySnapshot(
                revision: 1,
                queryGeneration: store.currentGeneration,
                items: [
                    PasteCardViewModel(
                        id: 951,
                        createdAtMs: 1_750_000_000_000,
                        kind: .text,
                        preview: "sheet teardown test",
                        title: nil,
                        sourceApp: "Notes",
                        sourceIconPath: nil,
                        thumbnailPath: nil,
                        colorArgb: nil,
                        fileCount: nil,
                        charCount: 19,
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
                        sizeBytes: 19,
                        favorite: false,
                        isRemote: false,
                        isLoading: false
                    )
                ],
                nextCursor: nil,
                hasMore: false
            )
        )

        let sheet = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 320, height: 200),
            styleMask: [.titled],
            backing: .buffered,
            defer: false
        )
        panel.beginSheet(sheet, completionHandler: nil)
        try await Task.sleep(for: .milliseconds(50))
        XCTAssertNotNil(panel.attachedSheet)

        // Hide while the sheet is still attached: zero-delay teardown must defer until sheet ends.
        controller.hidePanel(restoreFocus: false)
        try await Task.sleep(for: .milliseconds(50))
        XCTAssertTrue(controller.hasResidentPanel, "Panel must not tear down while a sheet is still attached")

        // Detaching the sheet triggers `windowDidEndSheet`, which reschedules teardown cleanly.
        panel.endSheet(sheet)
        let deadline = Date().addingTimeInterval(2.0)
        while controller.hasResidentPanel && Date() < deadline {
            try await Task.sleep(for: .milliseconds(25))
        }
        XCTAssertFalse(
            controller.hasResidentPanel,
            "Hidden panel must tear down once its attached sheet finishes detaching"
        )
        XCTAssertTrue(store.items.isEmpty, "Teardown after sheet detachment must release history items")
    }

    @MainActor
    func testVirtualizedHorizontalCardStripRTLKeepsLeadingEdgePinnedOnLivePrepend() throws {
        _ = NSApplication.shared
        let localeStore = LocaleStore(initialLocale: "fa")
        XCTAssertEqual(localeStore.swiftUILayoutDirection, .rightToLeft)
        let store = HistoryStore(pageSize: 50, localeStore: localeStore)
        let baseMs: Int64 = 1_750_000_000_000

        func makeCard(id: Int64) -> PasteCardViewModel {
            PasteCardViewModel(
                id: id,
                createdAtMs: baseMs + id * 1_000,
                kind: .text,
                preview: "RTL item #\(id)",
                title: "RTL \(id)",
                sourceApp: "Notes",
                sourceIconPath: nil,
                thumbnailPath: nil,
                colorArgb: nil,
                fileCount: nil,
                charCount: 12,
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
                sizeBytes: 12,
                favorite: false,
                isRemote: false,
                isLoading: false
            )
        }

        // Start with 4 cards (fits within 1200pt viewport).
        var currentCards: [PasteCardViewModel] = [4, 3, 2, 1].map(makeCard)
        store.applySnapshot(
            HistorySnapshot(
                revision: 1,
                queryGeneration: store.currentGeneration,
                items: currentCards,
                nextCursor: nil,
                hasMore: false
            )
        )

        let rootView = HistoryPanelView(
            store: store,
            focusToken: 1,
            onSelectPaste: { _, _ in },
            onClose: {}
        )
        let host = NSHostingView(rootView: rootView)
        host.frame = NSRect(x: 0, y: 0, width: 1200, height: SearchWindowMetrics.defaultHeight)
        let window = NSWindow(
            contentRect: host.frame,
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        window.contentView = host
        window.orderFrontRegardless()
        defer { window.orderOut(nil) }

        window.layoutIfNeeded()
        host.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.08))

        func findVirtualizedScrollView(in view: NSView) -> VirtualizedCardScrollView? {
            if let sv = view as? VirtualizedCardScrollView { return sv }
            for child in view.subviews {
                if let found = findVirtualizedScrollView(in: child) { return found }
            }
            return nil
        }

        let scrollView = try XCTUnwrap(findVirtualizedScrollView(in: host))
        let documentView = try XCTUnwrap(scrollView.documentView)
        let clipView = scrollView.contentView

        // Prepend card #5 and card #6 (crossing 1200pt viewport width): RTL leading edge must stay
        // pinned to `maxOffset` so the newest card is never pushed off-screen.
        for newId in [Int64(5), Int64(6)] {
            currentCards.insert(makeCard(id: newId), at: 0)
            store.applySnapshot(
                HistorySnapshot(
                    revision: UInt64(newId),
                    queryGeneration: store.currentGeneration,
                    items: currentCards,
                    nextCursor: nil,
                    hasMore: false
                )
            )
            host.layoutSubtreeIfNeeded()
            RunLoop.main.run(until: Date().addingTimeInterval(0.05))

            let maxOffset = max(0, documentView.bounds.width - clipView.bounds.width)
            XCTAssertGreaterThan(maxOffset, 0, "Expected scrollable RTL strip after adding card \(newId)")
            XCTAssertEqual(
                clipView.bounds.origin.x,
                maxOffset,
                accuracy: 1.0,
                "RTL strip at leading edge must stay pinned to newest card \(newId)"
            )
        }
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
    func testMultiFileDragURLPreloadStartsImmediatelyOnCardAppear() throws {
        _ = NSApplication.shared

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

        RunLoop.main.run(until: Date().addingTimeInterval(0.08))
        XCTAssertEqual(
            detailLoadCalls,
            1,
            "Multi-file drag URL preload must start immediately on card appearance"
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
