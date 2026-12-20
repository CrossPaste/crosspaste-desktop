import AppKit
import CrossPasteCore
import CrossPasteFFI
import Foundation
import XCTest

@MainActor
final class Phase3MacOSParityTests: XCTestCase {
    // MARK: - P3-2: Quit guard while storage migration is in progress

    func testPastePanelQuitMenuValidationRespectsIsQuitEnabled() {
        let controller = PastePanelWindowController(
            lifecycle: AppLifecycleController(),
            localeStore: LocaleStore(),
            notificationStore: NotificationStore()
        )
        let quitSelector = NSSelectorFromString("handleMenuQuit")
        let quitItem = NSMenuItem(title: "Quit", action: quitSelector, keyEquivalent: "")
        let showMainItem = NSMenuItem(
            title: "Show Main",
            action: NSSelectorFromString("handleMenuShowMain"),
            keyEquivalent: ""
        )

        var migrating = false
        controller.isQuitEnabled = { !migrating }

        XCTAssertTrue(controller.validateMenuItem(quitItem))
        XCTAssertTrue(controller.validateMenuItem(showMainItem))

        migrating = true
        XCTAssertFalse(controller.validateMenuItem(quitItem))
        XCTAssertTrue(controller.validateMenuItem(showMainItem))

        migrating = false
        XCTAssertTrue(controller.validateMenuItem(quitItem))
    }

    // MARK: - P3-3: Surface GlobalHotKeyManager.failedActions in ShortcutsStore

    func testShortcutsStoreTracksRegistrationFailedActions() {
        let store = ShortcutsStore(allowOfflineMutations: true)
        XCTAssertTrue(store.registrationFailedActions.isEmpty)
        XCTAssertFalse(store.isRegistrationFailed(.showSearch))

        store.setRegistrationFailedActions([.showSearch, .pastePlainText])
        XCTAssertTrue(store.isRegistrationFailed(.showSearch))
        XCTAssertTrue(store.isRegistrationFailed(.pastePlainText))
        XCTAssertFalse(store.isRegistrationFailed(.showMain))

        store.setRegistrationFailedActions([])
        XCTAssertTrue(store.registrationFailedActions.isEmpty)
        XCTAssertFalse(store.isRegistrationFailed(.showSearch))
    }

    // MARK: - P3-5: Localized empty state, tooltips, and startup messages

    func testPhase3LocalizedStringsResolveInEnglishAndChinese() throws {
        let en = LocaleStore(initialLocale: "en")
        XCTAssertEqual(en.t("no_pasteboard_activity_detected_yet"), "No clipboard activity detected yet 🤔")
        XCTAssertEqual(en.t("scroll_to_top"), "Scroll to top")
        XCTAssertEqual(en.t("no_matching_items"), "No matching items")
        XCTAssertEqual(en.t("clear_filters"), "Clear filters")
        XCTAssertEqual(en.t("loading"), "Loading…")
        XCTAssertEqual(en.t("no_text_preview_available"), "No text preview available.")
        XCTAssertEqual(en.t("file_count", ["count": "3"]), "3 files")
        XCTAssertEqual(en.t("crosspaste_still_starting"), "CrossPaste is still starting…")
        XCTAssertEqual(en.t("starting_crosspaste"), "Starting CrossPaste…")
        XCTAssertEqual(en.t("format_bold"), "Bold")
        XCTAssertEqual(en.t("format_italic"), "Italic")
        XCTAssertEqual(en.t("format_underline"), "Underline")
        XCTAssertEqual(en.t("format_strikethrough"), "Strikethrough")
        XCTAssertEqual(en.t("undo"), "Undo")
        XCTAssertEqual(en.t("redo"), "Redo")
        XCTAssertEqual(en.t("select_all"), "Select all")

        let zh = LocaleStore(initialLocale: "zh")
        XCTAssertEqual(zh.t("no_matching_items"), "没有匹配项")
        XCTAssertEqual(zh.t("clear_filters"), "清除筛选")
        XCTAssertEqual(zh.t("loading"), "加载中…")
        XCTAssertEqual(zh.t("file_count", ["count": "3"]), "3 个文件")
        XCTAssertEqual(zh.t("crosspaste_still_starting"), "CrossPaste 正在启动中…")

        let settingsStore = SettingsStore(allowOfflineMutations: false, localeStore: zh)
        XCTAssertFalse(settingsStore.update(SettingsPatch(enableSoundEffect: false)))
        XCTAssertEqual(settingsStore.lastErrorMessage, "CrossPaste 正在启动中…")

        let shortcutsStore = ShortcutsStore(allowOfflineMutations: false, localeStore: zh)
        XCTAssertNil(shortcutsStore.updateShortcut(action: .showSearch, keyCodes: []))
        XCTAssertEqual(shortcutsStore.lastErrorMessage, "CrossPaste 正在启动中…")
    }

    // MARK: - P3-6: Verify image file existence & raster format for Extract text (OCR)

    func testMacOSOCREligibilityChecksExistenceAndRasterFormat() {
        let existingPaths: Set<String> = [
            "/tmp/photo.png",
            "/tmp/scan.HEIC",
            "/tmp/vector.svg",
            "/tmp/doc.pdf",
        ]
        let exists: (String) -> Bool = { existingPaths.contains($0) }

        // Existing raster PNG -> eligible
        let pngCard = makeImageCard(thumbnailPath: "/tmp/photo.png", primaryFilePath: "/tmp/photo.png")
        XCTAssertTrue(MacOSOCREligibility.canExtractText(card: pngCard, fileExists: exists))

        // Existing uppercase HEIC -> eligible
        let heicCard = makeImageCard(thumbnailPath: "/tmp/scan.HEIC", primaryFilePath: "/tmp/scan.HEIC")
        XCTAssertTrue(MacOSOCREligibility.canExtractText(card: heicCard, fileExists: exists))

        // Missing raster file on disk -> excluded
        let missingCard = makeImageCard(
            thumbnailPath: "/tmp/deleted.png",
            primaryFilePath: "/tmp/deleted.png"
        )
        XCTAssertFalse(MacOSOCREligibility.canExtractText(card: missingCard, fileExists: exists))

        // Existing SVG vector file -> excluded
        let svgCard = makeImageCard(thumbnailPath: "/tmp/vector.svg", primaryFilePath: "/tmp/vector.svg")
        XCTAssertFalse(MacOSOCREligibility.canExtractText(card: svgCard, fileExists: exists))

        // Non-image format -> excluded
        let pdfCard = makeImageCard(thumbnailPath: "/tmp/doc.pdf", primaryFilePath: "/tmp/doc.pdf")
        XCTAssertFalse(MacOSOCREligibility.canExtractText(card: pdfCard, fileExists: exists))

        // Loading card -> excluded
        let loadingCard = makeImageCard(
            thumbnailPath: "/tmp/photo.png",
            primaryFilePath: "/tmp/photo.png",
            isLoading: true
        )
        XCTAssertFalse(MacOSOCREligibility.canExtractText(card: loadingCard, fileExists: exists))

        // Non-image kind -> excluded
        let fileCard = makeImageCard(
            kind: .file,
            thumbnailPath: "/tmp/photo.png",
            primaryFilePath: "/tmp/photo.png"
        )
        XCTAssertFalse(MacOSOCREligibility.canExtractText(card: fileCard, fileExists: exists))

        // Multi-image batch: pure SVG -> excluded
        let multiCard = makeImageCard(
            thumbnailPath: "/tmp/vector.svg",
            primaryFilePath: "/tmp/vector.svg",
            fileCount: 2
        )
        XCTAssertFalse(
            MacOSOCREligibility.canExtractText(
                card: multiCard,
                batchFilePaths: ["/tmp/vector.svg", "/tmp/other.svg"],
                fileExists: exists
            )
        )

        // Multi-image batch: mixed SVG + existing raster -> eligible
        XCTAssertTrue(
            MacOSOCREligibility.canExtractText(
                card: multiCard,
                batchFilePaths: ["/tmp/vector.svg", "/tmp/photo.png"],
                fileExists: exists
            )
        )

        // Multi-image batch: mixed SVG + missing raster -> excluded
        XCTAssertFalse(
            MacOSOCREligibility.canExtractText(
                card: multiCard,
                batchFilePaths: ["/tmp/vector.svg", "/tmp/missing.png"],
                fileExists: exists
            )
        )
    }

    private func makeImageCard(
        kind: PasteKind = .image,
        thumbnailPath: String?,
        primaryFilePath: String?,
        fileCount: UInt32? = 1,
        isLoading: Bool = false
    ) -> PasteCardViewModel {
        PasteCardViewModel(
            id: 1,
            createdAtMs: 1_700_000_000_000,
            kind: kind,
            preview: "",
            title: nil,
            sourceApp: nil,
            sourceIconPath: nil,
            thumbnailPath: thumbnailPath,
            colorArgb: nil,
            fileCount: fileCount,
            charCount: nil,
            urlTitle: nil,
            urlRaw: nil,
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
            isLoading: isLoading
        )
    }
}
