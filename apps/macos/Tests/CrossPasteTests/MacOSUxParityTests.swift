import AppKit
import CrossPasteFFI
import Foundation
import UniformTypeIdentifiers
import XCTest

@testable import CrossPasteCore

@MainActor
final class MacOSUxParityTests: XCTestCase {
    private final class DummyTarget: NSObject {
        @objc func dummyAction() {}
    }

    func testMainMenuControllerStructureAndRelocalization() throws {
        let localeStore = LocaleStore()
        let target = DummyTarget()
        let sel = #selector(DummyTarget.dummyAction)

        let controller = MainMenuController(
            localeStore: localeStore,
            actions: MainMenuActions(
                target: target,
                about: sel,
                devices: sel,
                pairingCode: sel,
                settings: sel,
                extensions: sel,
                importData: sel,
                exportData: sel,
                shortcutKeys: sel,
                checkForUpdates: sel,
                faq: sel,
                quit: sel
            )
        )

        // 5 top-level menus: App ("CrossPaste"), Edit, Sync, Action, Help.
        XCTAssertEqual(controller.mainMenu.items.count, 5)
        let appSubmenu = controller.mainMenu.items[0].submenu
        let editSubmenu = controller.mainMenu.items[1].submenu
        let syncSubmenu = controller.mainMenu.items[2].submenu
        let actionSubmenu = controller.mainMenu.items[3].submenu
        let helpSubmenu = controller.mainMenu.items[4].submenu

        XCTAssertNotNil(appSubmenu)
        XCTAssertNotNil(editSubmenu)
        XCTAssertEqual(syncSubmenu?.items.count, 2)
        XCTAssertEqual(actionSubmenu?.items.count, 4)
        XCTAssertEqual(helpSubmenu?.items.count, 4)

        // Edit menu exposes standard Cocoa responder selectors for text fields/views.
        let editKeyEquivalents = editSubmenu?.items.map(\.keyEquivalent) ?? []
        XCTAssertTrue(editKeyEquivalents.contains("c"))
        XCTAssertTrue(editKeyEquivalents.contains("v"))
        XCTAssertTrue(editKeyEquivalents.contains("x"))
        XCTAssertTrue(editKeyEquivalents.contains("a"))
        XCTAssertTrue(editKeyEquivalents.contains("z"))

        // App menu exposes About, Settings (Cmd+,), and Quit (Cmd+Q).
        let appKeyEquivalents = appSubmenu?.items.map(\.keyEquivalent) ?? []
        XCTAssertTrue(appKeyEquivalents.contains(","))
        XCTAssertTrue(appKeyEquivalents.contains("q"))

        // Switching to Persian updates titles and switches menus to right-to-left.
        let beforeSyncTitle = controller.mainMenu.items[2].title
        try localeStore.setLocale("fa")
        controller.refreshLocalization(localeStore: localeStore)
        XCTAssertEqual(controller.mainMenu.userInterfaceLayoutDirection, .rightToLeft)
        XCTAssertEqual(syncSubmenu?.userInterfaceLayoutDirection, .rightToLeft)
        XCTAssertEqual(controller.mainMenu.items[2].title, localeStore.t("sync"))
        XCTAssertNotEqual(beforeSyncTitle, controller.mainMenu.items[2].title)
    }

    func testNotificationStorePlaysSoundsAndRoutesSystemAlertsAsyncFallback() async {
        let store = NotificationStore()
        var playedSounds: [NotificationMessageType] = []
        var systemAlerts: [UiNotification] = []
        var soundEnabled = true
        var overlayVisible = false
        var systemAccepted = true

        store.isSoundEnabled = { soundEnabled }
        store.isInAppOverlayVisible = { overlayVisible }
        store.soundPlayer = { playedSounds.append($0) }
        store.systemNotifier = { notification, completion in
            systemAlerts.append(notification)
            let accepted = systemAccepted
            DispatchQueue.global(qos: .userInitiated).async {
                completion(accepted)
            }
        }

        // Hidden overlay + warning routes to system alert when macOS accepts delivery.
        store.pushLocal(title: "Too large", messageType: .warning, durationMs: nil)
        try? await Task.sleep(nanoseconds: 50_000_000)
        XCTAssertEqual(playedSounds, [.warning])
        XCTAssertEqual(systemAlerts.count, 1)
        XCTAssertTrue(store.activeToasts.isEmpty)

        // Hidden overlay + info stays in-app (matches DesktopNotificationManager.needsSystemNotification).
        store.pushLocal(title: "Copied", messageType: .info, durationMs: nil)
        XCTAssertEqual(systemAlerts.count, 1)
        XCTAssertEqual(store.activeToasts.count, 1)

        // When async system alert delivery fails or permission is denied, error falls back to in-app toast.
        systemAccepted = false
        store.pushLocal(title: "Sync error", messageType: .error, durationMs: nil)
        try? await Task.sleep(nanoseconds: 80_000_000)
        XCTAssertEqual(systemAlerts.count, 2)
        XCTAssertEqual(store.activeToasts.count, 2)
        XCTAssertEqual(store.activeToasts.first?.title, "Sync error")

        // Disabling sound suppresses sound playback.
        soundEnabled = false
        overlayVisible = true
        let countBefore = playedSounds.count
        store.pushLocal(title: "Done", messageType: .success, durationMs: nil)
        XCTAssertEqual(playedSounds.count, countBefore)
    }

    func testDropExtractorStartsProviderLoadsSynchronouslyAndMergesPayload() throws {
        let tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("crosspaste-sync-drop-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tempDir) }

        let fileA = tempDir.appendingPathComponent("a.txt")
        let fileB = tempDir.appendingPathComponent("b.txt")
        try Data("a".utf8).write(to: fileA)
        try Data("b".utf8).write(to: fileB)

        let providers = [
            NSItemProvider(object: fileA as NSURL),
            NSItemProvider(object: fileB as NSURL),
        ]

        let expectation = expectation(description: "extracted dropped files")
        var resultPayload: DroppedPastePayload?

        let started = MainWindowDropExtractor.startExtraction(
            from: providers,
            source: "Finder"
        ) { payload in
            Task { @MainActor in
                resultPayload = payload
                expectation.fulfill()
            }
        }
        XCTAssertTrue(started)

        wait(for: [expectation], timeout: 3.0)
        XCTAssertEqual(resultPayload?.source, "Finder")
        XCTAssertEqual(resultPayload?.filePaths, [fileA.path, fileB.path])
    }

    func testMainWindowDropExtractorRejectsRemoteFileURLHosts() {
        XCTAssertTrue(MainWindowDropExtractor.isLocalFileURL(URL(string: "file:///tmp/a.txt")!))
        XCTAssertTrue(MainWindowDropExtractor.isLocalFileURL(URL(string: "file://localhost/tmp/a.txt")!))
        XCTAssertTrue(MainWindowDropExtractor.isLocalFileURL(URL(string: "file://LOCALHOST/tmp/a.txt")!))
        XCTAssertFalse(MainWindowDropExtractor.isLocalFileURL(URL(string: "file://otherhost/etc/passwd")!))
        XCTAssertFalse(MainWindowDropExtractor.isLocalFileURL(URL(string: "file://192.168.1.5/share/a.txt")!))
        XCTAssertFalse(MainWindowDropExtractor.isLocalFileURL(URL(string: "https://example.com/a.txt")!))

        let remoteProvider = NSItemProvider()
        remoteProvider.registerItem(
            forTypeIdentifier: UTType.fileURL.identifier,
            loadHandler: { completion, _, _ in
                let data = Data("file://otherhost/etc/passwd".utf8)
                completion?(data as NSData, nil)
            }
        )
        let exp = expectation(description: "remote file URL rejected")
        var resultPayload: DroppedPastePayload?
        let started = MainWindowDropExtractor.startExtraction(
            from: [remoteProvider],
            source: "External"
        ) { payload in
            Task { @MainActor in
                resultPayload = payload
                exp.fulfill()
            }
        }
        XCTAssertTrue(started)
        wait(for: [exp], timeout: 3.0)
        XCTAssertEqual(resultPayload?.filePaths, [])
    }

    func testDropExtractorFallsBackToLaterProviderWhenFirstFails() {
        let failingProvider = NSItemProvider()
        failingProvider.registerItem(
            forTypeIdentifier: UTType.utf8PlainText.identifier,
            loadHandler: { completion, _, _ in
                completion?(nil, NSError(domain: "DropTest", code: 1))
            }
        )
        let validProvider = NSItemProvider(object: "recovered text" as NSString)
        let laterProvider = NSItemProvider(object: "later text" as NSString)

        let expectation = expectation(description: "fallback to second provider in order")
        var resultPayload: DroppedPastePayload?

        let started = MainWindowDropExtractor.startExtraction(
            from: [failingProvider, validProvider, laterProvider],
            source: "Safari"
        ) { payload in
            Task { @MainActor in
                resultPayload = payload
                expectation.fulfill()
            }
        }
        XCTAssertTrue(started)

        wait(for: [expectation], timeout: 3.0)
        XCTAssertEqual(resultPayload?.text, "recovered text")
    }

    func testMainWindowDropExtractorIdentifiesSingleImportArchive() throws {
        let tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("crosspaste-drop-test-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tempDir) }

        let archiveFile = tempDir.appendingPathComponent("backup.DATA")
        try Data("zip".utf8).write(to: archiveFile)
        let plainFile = tempDir.appendingPathComponent("note.txt")
        try Data("hi".utf8).write(to: plainFile)

        let singleArchivePayload = DroppedPastePayload(
            source: "Finder",
            filePaths: [archiveFile.path],
            text: nil,
            html: nil,
            rtf: nil,
            url: nil,
            imageBytes: nil
        )
        XCTAssertEqual(
            MainWindowDropExtractor.singleImportArchiveURL(from: singleArchivePayload),
            archiveFile
        )
        XCTAssertFalse(MainWindowDropExtractor.isEmpty(singleArchivePayload))

        // Multi-file drop or non-.data file is NOT treated as a single import archive.
        let multiFilePayload = DroppedPastePayload(
            source: "Finder",
            filePaths: [archiveFile.path, plainFile.path],
            text: nil,
            html: nil,
            rtf: nil,
            url: nil,
            imageBytes: nil
        )
        XCTAssertNil(MainWindowDropExtractor.singleImportArchiveURL(from: multiFilePayload))

        let plainPayload = DroppedPastePayload(
            source: "Finder",
            filePaths: [plainFile.path],
            text: nil,
            html: nil,
            rtf: nil,
            url: nil,
            imageBytes: nil
        )
        XCTAssertNil(MainWindowDropExtractor.singleImportArchiveURL(from: plainPayload))

        let emptyPayload = DroppedPastePayload(
            source: nil,
            filePaths: [],
            text: nil,
            html: nil,
            rtf: nil,
            url: nil,
            imageBytes: nil
        )
        XCTAssertTrue(MainWindowDropExtractor.isEmpty(emptyPayload))
    }

    func testSlideInStartFrameGuardsVerticallyStackedDisplays() {
        let lowerDisplay = NSRect(x: 0, y: 0, width: 1920, height: 1080)
        let upperDisplay = NSRect(x: 0, y: 1080, width: 1920, height: 1080)
        let rightDisplay = NSRect(x: 1920, y: 0, width: 1920, height: 1080)

        let upperTarget = NSRect(x: 0, y: 1080, width: 1920, height: 332)
        // Upper display above lower display must snap directly to targetFrame instead of flashing
        // inside the lower display.
        XCTAssertEqual(
            FloatingPanelController.slideInStartFrame(
                for: upperTarget,
                enableAnimation: true,
                reduceMotion: false,
                otherScreenFrames: [lowerDisplay]
            ),
            upperTarget
        )

        // Lower display with upper display above still slides up from below its own bottom edge.
        let lowerTarget = NSRect(x: 0, y: 0, width: 1920, height: 332)
        XCTAssertEqual(
            FloatingPanelController.slideInStartFrame(
                for: lowerTarget,
                enableAnimation: true,
                reduceMotion: false,
                otherScreenFrames: [upperDisplay]
            ),
            NSRect(x: 0, y: -332, width: 1920, height: 332)
        )

        // Side-by-side display sharing only x = 1920 edge does not block slide-in.
        XCTAssertEqual(
            FloatingPanelController.slideInStartFrame(
                for: lowerTarget,
                enableAnimation: true,
                reduceMotion: false,
                otherScreenFrames: [rightDisplay]
            ),
            NSRect(x: 0, y: -332, width: 1920, height: 332)
        )

        // Animation disabled or Reduce Motion enabled always snaps to targetFrame.
        XCTAssertEqual(
            FloatingPanelController.slideInStartFrame(
                for: lowerTarget,
                enableAnimation: false,
                reduceMotion: false
            ),
            lowerTarget
        )
        XCTAssertEqual(
            FloatingPanelController.slideInStartFrame(
                for: lowerTarget,
                enableAnimation: true,
                reduceMotion: true
            ),
            lowerTarget
        )
    }
}
