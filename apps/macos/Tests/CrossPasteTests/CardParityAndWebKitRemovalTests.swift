import AppKit
import CrossPasteFFI
import XCTest
@testable import CrossPasteCore

final class CardParityAndWebKitRemovalTests: XCTestCase {
    func testColorHexFormattingAndParsingMatchesKotlin() {
        let opaque = Int32(bitPattern: 0xFF1A_2B3C)
        XCTAssertEqual(ColorFormatting.rgbaHexString(fromArgb: opaque), "#1A2B3C")
        XCTAssertEqual(ColorFormatting.parseHexColor("#1a2b3c"), opaque)
        XCTAssertEqual(ColorFormatting.parseHexColor("1A2B3C"), opaque)

        let translucent = Int32(bitPattern: 0x80AA_BBCC)
        XCTAssertEqual(ColorFormatting.rgbaHexString(fromArgb: translucent), "#AABBCC80")
        XCTAssertEqual(ColorFormatting.parseHexColor("#AABBCC80"), translucent)
        XCTAssertEqual(ColorFormatting.parseHexColor("aabbcc80"), translucent)

        XCTAssertNil(ColorFormatting.parseHexColor(""))
        XCTAssertNil(ColorFormatting.parseHexColor("#12345"))
        XCTAssertNil(ColorFormatting.parseHexColor("#GGGGGG"))
    }

    func testWebKitFreeRichTextPreviewCacheParsesHtmlAndRtf() {
        let cache = RichTextPreviewCache()
        let htmlExp = expectation(description: "HTML preview parsed without WebKit")
        let html = "<p><b>Bold</b> and <i>Italic</i></p><p>Line &lt;2&gt;</p>"

        cache.loadAttributedString(
            cacheKey: "html-preview-test",
            html: html,
            rtf: nil,
            fontSize: 13,
            defaultTextColorArgb: Int32(bitPattern: 0xFF00_0000)
        ) { attributed in
            XCTAssertNotNil(attributed)
            XCTAssertEqual(attributed?.string, "Bold and Italic\nLine <2>")
            let boldFont = attributed?.attribute(.font, at: 0, effectiveRange: nil) as? NSFont
            XCTAssertTrue(boldFont?.fontDescriptor.symbolicTraits.contains(.bold) ?? false)
            XCTAssertNotNil(cache.cached(key: "html-preview-test"))
            htmlExp.fulfill()
        }

        let rtfExp = expectation(description: "RTF preview parsed on MainActor")
        let rtf = #"{\rtf1\ansi Hello RTF}"#
        cache.loadAttributedString(
            cacheKey: "rtf-preview-test",
            html: nil,
            rtf: rtf
        ) { attributed in
            XCTAssertNotNil(attributed)
            XCTAssertTrue(attributed?.string.contains("Hello RTF") ?? false)
            rtfExp.fulfill()
        }

        wait(for: [htmlExp, rtfExp], timeout: 5.0)
    }

    func testResolveOpenActionMatchesKotlinDesktopUISupport() {
        let colorArgb = Int32(bitPattern: 0xFF33_6699)
        let colorCard = makeCard(id: 1, kind: .color, colorArgb: colorArgb)
        XCTAssertEqual(
            PasteFileKindHelper.resolveOpenAction(for: colorCard),
            .openColorPicker(pasteId: 1, initialArgb: colorArgb)
        )

        let rtfCard = makeCard(id: 2, kind: .rtf)
        XCTAssertEqual(
            PasteFileKindHelper.resolveOpenAction(for: rtfCard),
            .openRtfTempFile(pasteId: 2)
        )

        let urlCard = makeCard(id: 3, kind: .url, urlRaw: "crosspaste.com/docs")
        XCTAssertEqual(
            PasteFileKindHelper.resolveOpenAction(for: urlCard),
            .openURL(URL(string: "https://crosspaste.com/docs")!)
        )

        let singleImage = makeCard(id: 4, kind: .image, thumbnailPath: "/tmp/a.png", fileCount: 1)
        XCTAssertEqual(
            PasteFileKindHelper.resolveOpenAction(for: singleImage, fileExists: { $0 == "/tmp/a.png" }),
            .openFileWithDefaultApp(path: "/tmp/a.png")
        )

        let multiImage = makeCard(id: 5, kind: .image, thumbnailPath: "/tmp/a.png", fileCount: 3)
        XCTAssertEqual(
            PasteFileKindHelper.resolveOpenAction(for: multiImage, fileExists: { $0 == "/tmp/a.png" }),
            .revealInFinder(path: "/tmp/a.png")
        )

        let videoFile = makeCard(id: 6, kind: .file, fileCount: 1, primaryFilePath: "/tmp/clip.mp4")
        XCTAssertEqual(
            PasteFileKindHelper.resolveOpenAction(
                for: videoFile,
                fileExists: { $0 == "/tmp/clip.mp4" },
                isDirectory: { _ in false }
            ),
            .openFileWithDefaultApp(path: "/tmp/clip.mp4")
        )

        for ext in ["mts", "m2ts", "vob", "ogv"] {
            let path = "/tmp/clip.\(ext)"
            let card = makeCard(id: 60, kind: .file, fileCount: 1, primaryFilePath: path)
            XCTAssertEqual(
                PasteFileKindHelper.resolveOpenAction(
                    for: card,
                    fileExists: { $0 == path },
                    isDirectory: { _ in false }
                ),
                .openFileWithDefaultApp(path: path),
                "Expected .\(ext) to open directly as a Kotlin-supported video format"
            )
        }

        // TypeScript `.ts` must NOT be treated as MPEG-TS video.
        let tsFile = makeCard(id: 61, kind: .file, fileCount: 1, primaryFilePath: "/tmp/index.ts")
        XCTAssertEqual(
            PasteFileKindHelper.resolveOpenAction(
                for: tsFile,
                fileExists: { $0 == "/tmp/index.ts" },
                isDirectory: { _ in false }
            ),
            .revealInFinder(path: "/tmp/index.ts")
        )

        let imageFile = makeCard(id: 7, kind: .file, fileCount: 1, primaryFilePath: "/tmp/photo.heic")
        XCTAssertEqual(
            PasteFileKindHelper.resolveOpenAction(
                for: imageFile,
                fileExists: { $0 == "/tmp/photo.heic" },
                isDirectory: { _ in false }
            ),
            .openFileWithDefaultApp(path: "/tmp/photo.heic")
        )

        let scriptFile = makeCard(id: 8, kind: .file, fileCount: 1, primaryFilePath: "/tmp/run.sh")
        XCTAssertEqual(
            PasteFileKindHelper.resolveOpenAction(
                for: scriptFile,
                fileExists: { $0 == "/tmp/run.sh" },
                isDirectory: { _ in false }
            ),
            .revealInFinder(path: "/tmp/run.sh")
        )

        let folderFile = makeCard(id: 9, kind: .file, fileCount: 1, primaryFilePath: "/tmp/archive.png")
        XCTAssertEqual(
            PasteFileKindHelper.resolveOpenAction(
                for: folderFile,
                fileExists: { $0 == "/tmp/archive.png" },
                isDirectory: { _ in true }
            ),
            .revealInFinder(path: "/tmp/archive.png")
        )

        let missingFile = makeCard(id: 10, kind: .file, fileCount: 1, primaryFilePath: "/tmp/missing.pdf")
        XCTAssertEqual(
            PasteFileKindHelper.resolveOpenAction(for: missingFile, fileExists: { _ in false }),
            .fileNotFound
        )

        // URL scheme whitelist: allow http/https/mailto/ftp and valid bare domains (including
        // query params with colons); reject relative paths, file/smb/javascript, and local paths.
        XCTAssertEqual(
            PasteFileKindHelper.normalizedURL(from: "http://example.com/a"),
            URL(string: "http://example.com/a")
        )
        XCTAssertEqual(
            PasteFileKindHelper.normalizedURL(from: "mailto:support@crosspaste.com"),
            URL(string: "mailto:support@crosspaste.com")
        )
        XCTAssertEqual(
            PasteFileKindHelper.normalizedURL(from: "ftp://files.example.com/pub"),
            URL(string: "ftp://files.example.com/pub")
        )
        XCTAssertEqual(
            PasteFileKindHelper.normalizedURL(from: "example.com/docs?next=https://other.example"),
            URL(string: "https://example.com/docs?next=https://other.example")
        )
        XCTAssertEqual(
            PasteFileKindHelper.normalizedURL(from: "192.168.1.10/status"),
            URL(string: "https://192.168.1.10/status")
        )
        XCTAssertEqual(
            PasteFileKindHelper.normalizedURL(from: "café.fr/menu"),
            URL(string: "https://café.fr/menu")
        )
        let svgImage = makeCard(id: 16, kind: .image, thumbnailPath: "/tmp/icon.svg", fileCount: 1)
        XCTAssertEqual(
            PasteFileKindHelper.resolveOpenAction(
                for: svgImage,
                fileExists: { $0 == "/tmp/icon.svg" },
                isDirectory: { _ in false }
            ),
            .revealInFinder(path: "/tmp/icon.svg")
        )
        let svgFile = makeCard(id: 17, kind: .file, fileCount: 1, primaryFilePath: "/tmp/icon.svg")
        XCTAssertEqual(
            PasteFileKindHelper.resolveOpenAction(
                for: svgFile,
                fileExists: { $0 == "/tmp/icon.svg" },
                isDirectory: { _ in false }
            ),
            .revealInFinder(path: "/tmp/icon.svg")
        )
        for rejected in [
            "file:///Applications/Calculator.app",
            "file:///tmp/evil.sh",
            "smb://host/share",
            "javascript:alert(1)",
            "/usr/bin/sh",
            "reports/summary.pdf",
            "../notes.txt",
            "./notes.txt",
            ".hidden/file.txt",
            "foo..bar/baz",
            "v1.0/notes",
            "https://",
            "mailto:",
            "https://example.com/\nfoo",
        ] {
            XCTAssertNil(
                PasteFileKindHelper.normalizedURL(from: rejected),
                "Expected disallowed URL to be rejected: \(rejected)"
            )
            let rejectedCard = makeCard(id: 11, kind: .url, urlRaw: rejected)
            XCTAssertEqual(
                PasteFileKindHelper.resolveOpenAction(for: rejectedCard),
                .invalidURL(rejected)
            )
        }

        // Single image card with a non-previewable file extension or directory must reveal instead of executing.
        let disguisedImage = makeCard(id: 12, kind: .image, thumbnailPath: "/tmp/evil.sh", fileCount: 1)
        XCTAssertEqual(
            PasteFileKindHelper.resolveOpenAction(
                for: disguisedImage,
                fileExists: { $0 == "/tmp/evil.sh" },
                isDirectory: { _ in false }
            ),
            .revealInFinder(path: "/tmp/evil.sh")
        )

        // Symlink disguised with a previewable media extension must reveal in Finder instead of opening target.
        let tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("crosspaste-symlink-open-\(UUID().uuidString)")
        try? FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tempDir) }
        let targetTxt = tempDir.appendingPathComponent("notes.txt")
        let linkPng = tempDir.appendingPathComponent("sample.png")
        let realPng = tempDir.appendingPathComponent("real.png")
        try? Data("not a png".utf8).write(to: targetTxt)
        try? Data("png".utf8).write(to: realPng)
        try? FileManager.default.createSymbolicLink(at: linkPng, withDestinationURL: targetTxt)

        let regularImageCard = makeCard(id: 15, kind: .file, fileCount: 1, primaryFilePath: realPng.path)
        XCTAssertEqual(
            PasteFileKindHelper.resolveOpenAction(for: regularImageCard),
            .openFileWithDefaultApp(path: realPng.path)
        )
        let symlinkFileCard = makeCard(id: 13, kind: .file, fileCount: 1, primaryFilePath: linkPng.path)
        XCTAssertEqual(
            PasteFileKindHelper.resolveOpenAction(for: symlinkFileCard),
            .revealInFinder(path: linkPng.path)
        )
        let symlinkImageCard = makeCard(id: 14, kind: .image, thumbnailPath: linkPng.path, fileCount: 1)
        XCTAssertEqual(
            PasteFileKindHelper.resolveOpenAction(for: symlinkImageCard),
            .revealInFinder(path: linkPng.path)
        )
    }

    @MainActor
    func testFileIconCacheResolvesNativeIconsForExistingMissingAndFallbackPaths() {
        let cache = FileIconCache()
        let existingIcon = cache.icon(forPath: "/System", pointSize: 64)
        XCTAssertEqual(existingIcon.size, NSSize(width: 64, height: 64))

        let extFallbackIcon = cache.icon(forPath: "/nonexistent/report.pdf", pointSize: 64)
        XCTAssertEqual(extFallbackIcon.size, NSSize(width: 64, height: 64))

        let genericIcon = cache.icon(forPath: nil, pointSize: 64)
        XCTAssertEqual(genericIcon.size, NSSize(width: 64, height: 64))
    }

    @MainActor
    func testHistoryStoreColorPickerOpenSaveAndDeactivateLifecycle() async {
        let probe = CardParityProbeHost()
        let store = HistoryStore()
        var feedback: [(String, NotificationMessageType)] = []
        store.onPushNotification = { title, type in
            feedback.append((title, type))
        }
        store.activateSubscription(host: probe)

        let oldArgb = Int32(bitPattern: 0xFF11_2233)
        let newArgb = Int32(bitPattern: 0xFFAA_BBCC)
        let card = makeCard(id: 42, kind: .color, colorArgb: oldArgb)

        store.openPasteItem(card)
        XCTAssertEqual(store.activeColorEdit, ColorEditTarget(pasteId: 42, initialArgb: oldArgb))

        probe.colorUpdateOutcome = .updated
        store.saveEditedColor(pasteId: 42, newArgb: newArgb, originalArgb: oldArgb)
        XCTAssertNil(store.activeColorEdit)

        let savedDeadline = Date().addingTimeInterval(2.0)
        while feedback.isEmpty && Date() < savedDeadline {
            try? await Task.sleep(nanoseconds: 20_000_000)
        }
        XCTAssertEqual(probe.lastColorUpdate?.pasteId, 42)
        XCTAssertEqual(probe.lastColorUpdate?.newArgb, newArgb)
        XCTAssertEqual(probe.lastColorUpdate?.originalArgb, oldArgb)
        XCTAssertEqual(feedback.last?.1, .success)

        // Conflict reports save failure error notification.
        feedback.removeAll()
        probe.colorUpdateOutcome = .conflict
        store.saveEditedColor(pasteId: 42, newArgb: newArgb, originalArgb: oldArgb)
        let conflictDeadline = Date().addingTimeInterval(2.0)
        while feedback.isEmpty && Date() < conflictDeadline {
            try? await Task.sleep(nanoseconds: 20_000_000)
        }
        XCTAssertEqual(feedback.last?.1, .error)

        // Deactivating clears any open color edit sheet target.
        store.openPasteItem(card)
        XCTAssertNotNil(store.activeColorEdit)
        store.deactivateSubscription()
        XCTAssertNil(store.activeColorEdit)
    }

    @MainActor
    func testMultiImageOcrMergesAllImagesAndReportsActualClipboardWriteOutcome() async {
        let probe = CardParityProbeHost()
        probe.detailFilePathsByPasteId[88] = ["/tmp/img1.png", "/tmp/img2.png", "/tmp/img3.png"]
        let store = HistoryStore()
        var feedback: [(String, NotificationMessageType)] = []
        store.onPushNotification = { title, type in
            feedback.append((title, type))
        }
        store.activateSubscription(host: probe)

        var receivedPaths: [[String]] = []
        store.ocrRecognizer = { paths, _, completion in
            Task { @MainActor in
                receivedPaths.append(paths)
                // Simulate first image having no text while subsequent images have text.
                let perPath: [String: String] = [
                    "/tmp/img1.png": "",
                    "/tmp/img2.png": "Second Page",
                    "/tmp/img3.png": "Third Page",
                ]
                let combined = paths.compactMap { perPath[$0] }.filter { !$0.isEmpty }.joined(separator: "\n")
                completion(.success(combined))
            }
        }

        let multiImageCard = makeCard(
            id: 88,
            kind: .image,
            thumbnailPath: "/tmp/img1.png",
            fileCount: 3,
            primaryFilePath: "/tmp/img1.png"
        )

        // 1. Successful clipboard write reports success and records merged text once.
        probe.extractedTextOutcome = PasteWriteOutcome(
            pasteId: 901,
            writtenToClipboard: true,
            readyToPaste: true
        )
        store.extractTextFromPaste(multiImageCard)
        let okDeadline = Date().addingTimeInterval(2.0)
        while feedback.isEmpty && Date() < okDeadline {
            try? await Task.sleep(nanoseconds: 20_000_000)
        }
        XCTAssertEqual(receivedPaths.last, ["/tmp/img1.png", "/tmp/img2.png", "/tmp/img3.png"])
        XCTAssertEqual(probe.recordedExtractedTexts, ["Second Page\nThird Page"])
        XCTAssertEqual(feedback.last?.1, .success)

        // 2. Clipboard write failure must report error instead of false success.
        feedback.removeAll()
        probe.extractedTextOutcome = PasteWriteOutcome(
            pasteId: 902,
            writtenToClipboard: false,
            readyToPaste: false
        )
        store.extractTextFromPaste(multiImageCard)
        let failDeadline = Date().addingTimeInterval(2.0)
        while feedback.isEmpty && Date() < failDeadline {
            try? await Task.sleep(nanoseconds: 20_000_000)
        }
        XCTAssertEqual(probe.recordedExtractedTexts.count, 2)
        XCTAssertEqual(feedback.last?.1, .error)
    }

    private func makeCard(
        id: Int64,
        kind: PasteKind,
        preview: String = "",
        thumbnailPath: String? = nil,
        colorArgb: Int32? = nil,
        fileCount: UInt32? = nil,
        urlRaw: String? = nil,
        primaryFilePath: String? = nil
    ) -> PasteCardViewModel {
        PasteCardViewModel(
            id: id,
            createdAtMs: 1_700_000_000_000,
            kind: kind,
            preview: preview,
            title: nil,
            sourceApp: nil,
            sourceIconPath: nil,
            thumbnailPath: thumbnailPath,
            colorArgb: colorArgb,
            fileCount: fileCount,
            charCount: nil,
            urlTitle: nil,
            urlRaw: urlRaw,
            primaryFileName: primaryFilePath.map { ($0 as NSString).lastPathComponent },
            primaryFilePath: primaryFilePath,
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
    }
}

private final class CardParityProbeHost: AppHostProtocol, @unchecked Sendable {
    private let lock = NSLock()
    var colorUpdateOutcome: PasteEditOutcome = .updated
    var lastColorUpdate: (pasteId: Int64, newArgb: Int32, originalArgb: Int32)?
    var extractedTextOutcome: PasteWriteOutcome? = PasteWriteOutcome(
        pasteId: 100,
        writtenToClipboard: true,
        readyToPaste: true
    )
    var recordedExtractedTexts: [String] = []
    var detailFilePathsByPasteId: [Int64: [String]] = [:]

    func updatePasteColor(
        pasteId: Int64,
        newColorArgb: Int32,
        originalColorArgb: Int32
    ) throws -> PasteEditOutcome {
        lock.lock()
        defer { lock.unlock() }
        lastColorUpdate = (pasteId, newColorArgb, originalColorArgb)
        return colorUpdateOutcome
    }

    func prepareRtfTempFile(pasteId: Int64) throws -> String { "" }
    func recordExtractedText(text: String) throws -> PasteWriteOutcome? {
        lock.lock()
        defer { lock.unlock() }
        recordedExtractedTexts.append(text)
        return extractedTextOutcome
    }

    // Minimal stubs for unused AppHostProtocol members
    func pluginsDirectory() throws -> String { "/tmp/plugins" }
    func currentPlugins() throws -> PluginListSnapshot {
        PluginListSnapshot(revision: 1, pluginsDirectory: "/tmp/plugins", plugins: [])
    }
    func reloadPlugins() throws -> PluginListSnapshot { try currentPlugins() }
    func setPluginEnabled(
        directoryPath: String,
        enabled: Bool,
        approval: PluginEnableApproval?
    ) throws -> PluginListSnapshot { try currentPlugins() }
    func subscribePlugins(listener: PluginsListener) throws -> PluginsSubscriptionHandle {
        throw NSError(domain: "CardParityProbeHost", code: 0)
    }
    func runPluginOnPaste(directoryPath: String, pasteId: Int64, actionId: String?) throws -> PluginRunResult {
        PluginRunResult(openedUrl: nil)
    }
    func openServicePluginSettings(directoryPath: String) throws {}
    func restartServicePlugin(directoryPath: String) throws -> PluginListSnapshot {
        PluginListSnapshot(revision: 1, pluginsDirectory: "", plugins: [])
    }
    func addDeviceManually(ip: String, port: UInt16) throws -> AddDeviceOutcome {
        throw NSError(domain: "CardParityProbeHost", code: 0)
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
    func currentSavedNotifications() -> NotificationCenterSnapshot {
        NotificationCenterSnapshot(revision: 1, loaded: true, entries: [], hasSavedNotifications: false)
    }
    func currentSettings() throws -> SettingsSnapshot { SettingsStore.defaultSnapshot() }
    func currentShortcuts() throws -> ShortcutsSnapshot { CrossPasteFFI.defaultShortcutsSnapshot() }
    func cutPaste(pasteId: Int64, undoDelayMs: Int64) throws -> PasteWriteOutcome {
        PasteWriteOutcome(pasteId: pasteId, writtenToClipboard: true, readyToPaste: true)
    }
    func deletePaste(pasteId: Int64) throws {}
    func deleteTag(tagId: Int64) throws {}
    func distinctPasteSources() throws -> [String] { [] }
    func exportPastes(request: ExportRequest, listener: TransferProgressListener?) throws -> ExportResult { .empty }
    func formatRelativeTimes(timestampsMs: [Int64]) -> [RelativeTime] { [] }
    func getPasteDetail(pasteId: Int64) throws -> PasteDetailViewModel {
        lock.lock()
        let paths = detailFilePathsByPasteId[pasteId]
        lock.unlock()
        if let paths {
            return PasteDetailViewModel(
                id: pasteId,
                createdAtMs: 1_700_000_000_000,
                kind: .image,
                title: nil,
                sourceApp: nil,
                sourceIconPath: nil,
                fullText: nil,
                html: nil,
                rtf: nil,
                url: nil,
                urlTitle: nil,
                colorArgb: nil,
                imagePath: paths.first,
                imageWidth: nil,
                imageHeight: nil,
                filePaths: paths,
                sizeBytes: 128,
                favorite: false,
                isRemote: false,
                tagIds: []
            )
        }
        throw CrossPasteError.PasteNotFound(pasteId: pasteId)
    }
    func getPasteTags(pasteId: Int64) throws -> [Int64] { [] }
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
    func ignoreVerifyDevice(appInstanceId: String) throws {}
    func importPastes(archivePath: String, listener: TransferProgressListener?) throws -> ImportResult {
        .completed(successCount: 0, totalCount: 0)
    }
    func isRunning() -> Bool { true }
    func listConnectedDevices() throws -> [ConnectedDeviceViewModel] { [] }
    func listTags() throws -> [PasteTagViewModel] { [] }
    func loadChangelogEntries() -> [ChangelogEntry] { [] }
    func loadPasteForEdit(pasteId: Int64) throws -> PasteEditSession {
        throw CrossPasteError.PasteNotFound(pasteId: pasteId)
    }
    func loadSavedNotifications() throws -> NotificationCenterSnapshot {
        NotificationCenterSnapshot(revision: 1, loaded: true, entries: [], hasSavedNotifications: false)
    }
    func migrateStorageAndShutdown(targetPath: String) throws {}
    func pairNearbyDevice(appInstanceId: String) throws {}
    func pairingQrStart() throws {}
    func pairingQrStop() throws {}
    func pairingV3Cancel(sessionId: String) throws -> Bool { false }
    func pairingV3CloseAcceptanceWindow() throws {}
    func pairingV3Dismiss(sessionId: String) throws -> Bool { false }
    func pairingV3OpenAcceptanceWindow() throws {}
    func pairingV3Recover(sessionId: String) throws -> PairingV3UiResult {
        throw NSError(domain: "CardParityProbeHost", code: 0)
    }
    func pairingV3Reject(sessionId: String) throws -> Bool { false }
    func pairingV3RenewAcceptanceWindow() throws {}
    func pairingV3Restart(sessionId: String, peerAppInstanceId: String) throws -> PairingV3UiResult {
        throw NSError(domain: "CardParityProbeHost", code: 0)
    }
    func pairingV3Start(peerAppInstanceId: String) throws -> PairingV3UiResult {
        throw NSError(domain: "CardParityProbeHost", code: 0)
    }
    func pairingV3SubmitPin(sessionId: String, pin: String) throws -> PairingV3UiResult {
        throw NSError(domain: "CardParityProbeHost", code: 0)
    }
    func pasteSelected(pasteId: Int64, mode: PasteWriteMode) throws -> PasteWriteOutcome {
        PasteWriteOutcome(pasteId: pasteId, writtenToClipboard: true, readyToPaste: true)
    }
    func prepareShortcutPaste(kind: ShortcutPasteKind) throws -> PasteWriteOutcome? { nil }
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
    func resetShortcuts() throws -> ShortcutsSnapshot { CrossPasteFFI.defaultShortcutsSnapshot() }
    func saveNotification(
        titleKey: String,
        messageKey: String?,
        messageType: NotificationMessageType,
        onceKey: String?,
        messageArgs: [String]
    ) throws -> Bool { false }
    func searchWindowHeight() -> UInt32 { 332 }
    func seedChangelogVersionIfNeeded() throws -> SettingsSnapshot { SettingsStore.defaultSnapshot() }
    func sendNotification(
        title: String,
        message: String?,
        messageType: NotificationMessageType,
        durationMs: UInt64?
    ) throws {}
    func setLocale(locale: String) throws -> LocaleSnapshot { currentLocale() }
    func shortcutKeyCatalog() -> [ShortcutKeyViewModel] { [] }
    func shutdown() {}
    func subscribeDevices(listener: DevicesListener) throws -> DevicesSubscriptionHandle {
        throw NSError(domain: "CardParityProbeHost", code: 0)
    }
    func subscribeHistory(initialQuery: HistoryQuery, listener: HistoryListener) throws -> SubscriptionHandle {
        throw NSError(domain: "CardParityProbeHost", code: 0)
    }
    func subscribeLocale(listener: LocaleListener) throws -> LocaleSubscriptionHandle {
        throw NSError(domain: "CardParityProbeHost", code: 0)
    }
    func subscribeNotifications(listener: NotificationListener) throws -> NotificationSubscriptionHandle {
        throw NSError(domain: "CardParityProbeHost", code: 0)
    }
    func subscribeSavedNotifications(listener: NotificationCenterListener) throws -> NotificationCenterSubscriptionHandle {
        throw NSError(domain: "CardParityProbeHost", code: 0)
    }
    func subscribeSettings(listener: SettingsListener) throws -> SettingsSubscriptionHandle {
        throw NSError(domain: "CardParityProbeHost", code: 0)
    }
    func currentNetworkInterfaces() throws -> NetworkInterfacesSnapshot {
        NetworkInterfacesSnapshot(revision: 1, interfaces: [])
    }
    func subscribeNetworkInterfaces(listener: NetworkInterfacesListener) throws -> NetworkInterfacesSubscriptionHandle {
        throw NSError(domain: "CardParityProbeHost", code: 0)
    }
    func currentSyncProgress() throws -> SyncProgressSnapshot {
        SyncProgressSnapshot(revision: 1, items: [])
    }
    func subscribeSyncProgress(listener: SyncProgressListener) throws -> SyncProgressSubscriptionHandle {
        throw NSError(domain: "CardParityProbeHost", code: 0)
    }
    func notifyNetworkChanged() throws {}
    func notifySystemWake() throws {}
    func subscribeShortcuts(listener: ShortcutsListener) throws -> ShortcutsSubscriptionHandle {
        throw NSError(domain: "CardParityProbeHost", code: 0)
    }
    func supportedLocales() -> [LocaleInfo] { [] }
    func syncPasteToDevice(pasteId: Int64, targetAppInstanceId: String) throws {}
    func syncStatus() -> SyncStatus { .running(port: 13129) }
    func toVerifyDevice(appInstanceId: String) throws {}
    func togglePasteTag(pasteId: Int64, tagId: Int64) throws -> [Int64] { [] }
    func translate(key: String, args: [TextArg]) -> String { key }
    func unblockDevice(appInstanceId: String) throws -> Bool { false }
    func updateDeviceAllowReceive(appInstanceId: String, allowReceive: Bool) throws {}
    func updateDeviceAllowSend(appInstanceId: String, allowSend: Bool) throws {}
    func updateDeviceNoteName(appInstanceId: String, noteName: String) throws {}
    func updatePasteRichTextContent(
        pasteId: Int64,
        document: RichTextDocument,
        originalContentHash: String
    ) throws -> PasteEditOutcome { .updated }
    func updatePasteTextContent(
        pasteId: Int64,
        text: String,
        originalContentHash: String
    ) throws -> PasteEditOutcome { .updated }
    func updatePasteTitle(pasteId: Int64, title: String) throws {}
    func updateSettings(patch: SettingsPatch) throws -> SettingsSnapshot { SettingsStore.defaultSnapshot() }
    func updateShortcut(action: ShortcutAction, keyCodes: [Int32]) throws -> ShortcutUpdateResult {
        .updated(snapshot: CrossPasteFFI.defaultShortcutsSnapshot())
    }
    func updateTagColor(tagId: Int64, color: Int64) throws {}
    func validateLargeFileDestination(path: String) throws -> String? { nil }
}
