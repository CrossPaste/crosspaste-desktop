import AppKit
import CrossPasteCore
import CrossPasteFFI
import SwiftUI
import XCTest

final class StorageAndTransferTests: XCTestCase {
    @MainActor
    func testCleanTimeOptionsAndFormatBytesMatchKotlin() {
        let options = CrossPasteFFI.cleanTimeOptions()
        XCTAssertEqual(options.count, 16)
        XCTAssertEqual(options.first?.days, 1)
        XCTAssertEqual(options.first?.unitKey, "day")
        XCTAssertEqual(options[6].days, 7)
        XCTAssertEqual(options[6].unitKey, "week")
        XCTAssertEqual(options.last?.days, 365)
        XCTAssertEqual(options.last?.unitKey, "year")

        XCTAssertEqual(CrossPasteFFI.formatStorageBytes(bytes: 0), "0 B")
        XCTAssertEqual(CrossPasteFFI.formatStorageBytes(bytes: 1024), "1 KB")
        XCTAssertEqual(CrossPasteFFI.formatStorageBytes(bytes: 1536), "1.5 KB")
        XCTAssertEqual(CrossPasteFFI.formatStorageBytes(bytes: 1_863_330), "1.7 MB")

        let textOptions = CrossPasteFFI.textRetentionOptions()
        XCTAssertEqual(textOptions.first?.minutes, 0)
        XCTAssertEqual(textOptions.first?.unitKey, "forever")
        XCTAssertTrue(textOptions.contains(where: { $0.minutes == 1 && $0.unitKey == "minute" }))
        XCTAssertTrue(textOptions.contains(where: { $0.minutes == 30 && $0.unitKey == "minute" }))
        let withCustom = CrossPasteFFI.textRetentionOptionsForSelection(selectedMinutes: 7)
        XCTAssertEqual(withCustom.count, textOptions.count + 1)
        XCTAssertTrue(withCustom.contains(where: { $0.minutes == 7 && $0.quantity == 7 && $0.unitKey == "minute" }))
    }

    @MainActor
    func testStorageStoreRefreshesStatisticsClearsUntaggedAndRunsExportImport() async throws {
        let probe = StorageProbeHost()
        let store = StorageStore()
        let localeStore = LocaleStore()
        let notificationStore = NotificationStore()
        store.attach(host: probe, defaultMaxSyncFileSizeMib: 256)
        XCTAssertEqual(store.exportMaxFileSizeMib, 256)

        store.refreshStatistics()
        try await waitUntil { store.statistics != nil }
        XCTAssertEqual(store.statistics?.pasteCount, 5)
        XCTAssertEqual(store.statistics?.pasteSizeFormatted, "2 KB")

        store.setTaggedOnlyStatistics(true)
        try await waitUntil { store.statistics?.pasteCount == 2 }
        XCTAssertEqual(store.statistics?.pasteSizeFormatted, "512 B")

        store.showClearConfirmDialog = true
        store.clearUntaggedPastes(localeStore: localeStore, notificationStore: notificationStore)
        try await waitUntil { !store.isClearingUntagged && probe.clearUntaggedCalls == 1 }
        XCTAssertFalse(store.showClearConfirmDialog)

        // Export flow
        store.toggleExportKind(.color)
        XCTAssertFalse(store.exportSelectedKinds.contains(.color))
        store.exportTaggedOnly = true
        store.exportSizeFilterEnabled = true
        store.exportMaxFileSizeMib = 64
        store.startExport(toDirectory: URL(fileURLWithPath: "/tmp"), notificationStore: notificationStore)
        try await waitUntil { !store.isExporting && probe.lastExportRequest != nil }
        XCTAssertEqual(probe.lastExportRequest?.onlyTagged, true)
        XCTAssertEqual(probe.lastExportRequest?.maxFileSizeMib, 64)
        XCTAssertEqual(probe.lastExportRequest?.kinds.contains(.color), false)

        // Import flow (mirrors PasteImportSelection lifecycle)
        let archiveURL = URL(fileURLWithPath: "/tmp/crosspaste-export-123.data")
        store.selectImportFile(archiveURL)
        XCTAssertEqual(store.selectedImportURL, archiveURL)
        store.startImport(notificationStore: notificationStore)
        try await waitUntil { !store.isImporting && store.importOutcome != nil }
        XCTAssertNil(store.selectedImportURL)
        XCTAssertEqual(store.importOutcome?.fileName, "crosspaste-export-123.data")
        XCTAssertEqual(store.importOutcome?.result, .completed(successCount: 3, totalCount: 4))
    }

    @MainActor
    func testStorageMigrationConfirmInvokesShutdownAndRelaunchCallback() async throws {
        let probe = StorageProbeHost()
        let store = StorageStore()
        let localeStore = LocaleStore()
        let notificationStore = NotificationStore()
        store.attach(host: probe)

        var relaunched = false
        store.onRequestRelaunchAfterMigration = {
            relaunched = true
        }
        store.pendingMigrationPath = "/tmp/new-storage"
        store.confirmMigration(localeStore: localeStore, notificationStore: notificationStore)

        try await waitUntil(timeoutSeconds: 2.0) { relaunched }
        XCTAssertEqual(probe.migratedTargetPath, "/tmp/new-storage")
        XCTAssertNil(store.pendingMigrationPath)
        XCTAssertFalse(store.isMigrating)
    }

    @MainActor
    func testStorageMigrationFailureDistinguishesPreShutdownAndPostShutdownRecovery() async throws {
        // 1. Pre-shutdown error: host stays running -> no recovery callback, direct error toast.
        let preShutdownProbe = StorageProbeHost()
        preShutdownProbe.migrationError = CrossPasteError.InvalidInput(message: "directory_not_empty")
        preShutdownProbe.stopsHostOnMigrationFailure = false

        let store = StorageStore()
        let localeStore = LocaleStore()
        let notificationStore = NotificationStore()
        store.attach(host: preShutdownProbe)

        var recoveredMessages: [String] = []
        store.onRecoverAfterMigrationFailure = { msg in
            recoveredMessages.append(msg)
        }
        store.pendingMigrationPath = "/tmp/non-empty"
        store.confirmMigration(localeStore: localeStore, notificationStore: notificationStore)

        try await waitUntil { !store.isMigrating && store.pendingMigrationPath == nil }
        XCTAssertTrue(recoveredMessages.isEmpty)
        XCTAssertEqual(notificationStore.activeToasts.last?.messageType, .error)

        // 2. Post-shutdown I/O error: host stopped -> invokes recovery callback with error message.
        let postShutdownProbe = StorageProbeHost()
        postShutdownProbe.migrationError = CrossPasteError.InvalidInput(message: "No space left on device")
        postShutdownProbe.stopsHostOnMigrationFailure = true

        store.attach(host: postShutdownProbe)
        store.pendingMigrationPath = "/tmp/full-disk"
        store.confirmMigration(localeStore: localeStore, notificationStore: notificationStore)

        try await waitUntil { !store.isMigrating && recoveredMessages.count == 1 }
        XCTAssertEqual(recoveredMessages.first, "No space left on device")
        XCTAssertNil(store.pendingMigrationPath)
    }

    @MainActor
    func testStorageExportImportViewsInstantiateAndLayout() {
        let localeStore = LocaleStore()
        let settingsStore = SettingsStore(allowOfflineMutations: true)
        let storageStore = StorageStore()
        let notificationStore = NotificationStore()

        let storageHost = NSHostingView(
            rootView: StorageSettingsView(
                localeStore: localeStore,
                settingsStore: settingsStore,
                storageStore: storageStore,
                notificationStore: notificationStore
            )
            .environment(\.crossPasteTheme, .light)
            .frame(width: 440, height: 636)
        )
        storageHost.layoutSubtreeIfNeeded()
        XCTAssertEqual(storageHost.fittingSize.width, 440, accuracy: 1)

        let exportHost = NSHostingView(
            rootView: ExportRouteView(
                localeStore: localeStore,
                settingsStore: settingsStore,
                storageStore: storageStore,
                notificationStore: notificationStore
            )
            .environment(\.crossPasteTheme, .dark)
            .frame(width: 440, height: 636)
        )
        exportHost.layoutSubtreeIfNeeded()
        XCTAssertEqual(exportHost.fittingSize.width, 440, accuracy: 1)

        let importHost = NSHostingView(
            rootView: ImportRouteView(
                localeStore: localeStore,
                storageStore: storageStore,
                notificationStore: notificationStore
            )
            .environment(\.crossPasteTheme, .light)
            .frame(width: 440, height: 636)
        )
        importHost.layoutSubtreeIfNeeded()
        XCTAssertEqual(importHost.fittingSize.width, 440, accuracy: 1)
    }

    @MainActor
    private func waitUntil(
        timeoutSeconds: TimeInterval = 1.0,
        condition: @MainActor () -> Bool
    ) async throws {
        let deadline = Date().addingTimeInterval(timeoutSeconds)
        while !condition() {
            if Date() >= deadline {
                XCTFail("Timed out waiting for condition")
                return
            }
            try await Task.sleep(nanoseconds: 20_000_000)
        }
    }
}

private final class StorageProbeHost: AppHostProtocol, @unchecked Sendable {
    private let lock = NSLock()
    private(set) var clearUntaggedCalls = 0
    private(set) var lastExportRequest: ExportRequest?
    private(set) var migratedTargetPath: String?
    var migrationError: Error?
    var stopsHostOnMigrationFailure = false
    private var running = true

    func getStorageStatistics(taggedOnly: Bool) throws -> StorageStatisticsViewModel {
        if taggedOnly {
            return StorageStatisticsViewModel(
                pasteCount: 2, pasteSizeBytes: 512, pasteSizeFormatted: "512 B",
                textCount: 2, textSizeBytes: 512, textSizeFormatted: "512 B",
                colorCount: 0, colorSizeBytes: 0, colorSizeFormatted: "0 B",
                urlCount: 0, urlSizeBytes: 0, urlSizeFormatted: "0 B",
                htmlCount: 0, htmlSizeBytes: 0, htmlSizeFormatted: "0 B",
                rtfCount: 0, rtfSizeBytes: 0, rtfSizeFormatted: "0 B",
                imageCount: 0, imageSizeBytes: 0, imageSizeFormatted: "0 B",
                fileCount: 0, fileSizeBytes: 0, fileSizeFormatted: "0 B"
            )
        }
        return StorageStatisticsViewModel(
            pasteCount: 5, pasteSizeBytes: 2048, pasteSizeFormatted: "2 KB",
            textCount: 5, textSizeBytes: 2048, textSizeFormatted: "2 KB",
            colorCount: 0, colorSizeBytes: 0, colorSizeFormatted: "0 B",
            urlCount: 0, urlSizeBytes: 0, urlSizeFormatted: "0 B",
            htmlCount: 0, htmlSizeBytes: 0, htmlSizeFormatted: "0 B",
            rtfCount: 0, rtfSizeBytes: 0, rtfSizeFormatted: "0 B",
            imageCount: 0, imageSizeBytes: 0, imageSizeFormatted: "0 B",
            fileCount: 0, fileSizeBytes: 0, fileSizeFormatted: "0 B"
        )
    }

    func clearUntaggedPastes() throws -> UInt64 {
        lock.lock()
        clearUntaggedCalls += 1
        lock.unlock()
        return 3
    }

    func validateLargeFileDestination(path: String) throws -> String? { nil }
    func checkStorageMigrationPath(path: String) throws -> String? { nil }

    func migrateStorageAndShutdown(targetPath: String) throws {
        lock.lock()
        migratedTargetPath = targetPath
        let err = migrationError
        if err != nil && stopsHostOnMigrationFailure {
            running = false
        }
        lock.unlock()
        if let err {
            throw err
        }
    }

    func exportPastes(request: ExportRequest, listener: TransferProgressListener?) throws -> ExportResult {
        lock.lock()
        lastExportRequest = request
        lock.unlock()
        listener?.onProgress(progress: 0.5)
        listener?.onProgress(progress: 1.0)
        return .success(fileName: "crosspaste-export-1.data", exportedCount: 2)
    }

    func importPastes(archivePath: String, listener: TransferProgressListener?) throws -> ImportResult {
        listener?.onProgress(progress: 0.5)
        listener?.onProgress(progress: 1.0)
        return .completed(successCount: 3, totalCount: 4)
    }

    // Minimal stubs for unused AppHostProtocol members
    func addDeviceManually(ip: String, port: UInt16) throws -> AddDeviceOutcome {
        throw NSError(domain: "StorageProbeHost", code: 0)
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
    func currentShortcuts() throws -> ShortcutsSnapshot { CrossPasteFFI.defaultShortcutsSnapshot() }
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
    func isRunning() -> Bool {
        lock.lock()
        defer { lock.unlock() }
        return running
    }
    func listConnectedDevices() throws -> [ConnectedDeviceViewModel] { [] }
    func listTags() throws -> [PasteTagViewModel] { [] }
    func loadPasteForEdit(pasteId: Int64) throws -> PasteEditSession {
        throw CrossPasteError.PasteNotFound(pasteId: pasteId)
    }
    func pairNearbyDevice(appInstanceId: String) throws {}
    func pairingQrStart() throws {}
    func pairingQrStop() throws {}
    func pairingV3Cancel(sessionId: String) throws -> Bool { false }
    func pairingV3CloseAcceptanceWindow() throws {}
    func pairingV3Dismiss(sessionId: String) throws -> Bool { false }
    func pairingV3OpenAcceptanceWindow() throws {}
    func pairingV3Recover(sessionId: String) throws -> PairingV3UiResult {
        throw NSError(domain: "StorageProbeHost", code: 0)
    }
    func pairingV3Reject(sessionId: String) throws -> Bool { false }
    func pairingV3RenewAcceptanceWindow() throws {}
    func pairingV3Restart(sessionId: String, peerAppInstanceId: String) throws -> PairingV3UiResult {
        throw NSError(domain: "StorageProbeHost", code: 0)
    }
    func pairingV3Start(peerAppInstanceId: String) throws -> PairingV3UiResult {
        throw NSError(domain: "StorageProbeHost", code: 0)
    }
    func pairingV3SubmitPin(sessionId: String, pin: String) throws -> PairingV3UiResult {
        throw NSError(domain: "StorageProbeHost", code: 0)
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
    func searchWindowHeight() -> UInt32 { 332 }
    func sendNotification(title: String, message: String?, messageType: NotificationMessageType, durationMs: UInt64?) throws {}
    func setLocale(locale: String) throws -> LocaleSnapshot { currentLocale() }
    func shortcutKeyCatalog() -> [ShortcutKeyViewModel] { CrossPasteFFI.shortcutKeyCatalog() }
    func shutdown() {}
    func subscribeDevices(listener: DevicesListener) throws -> DevicesSubscriptionHandle {
        throw NSError(domain: "StorageProbeHost", code: 0)
    }
    func subscribeHistory(initialQuery: HistoryQuery, listener: HistoryListener) throws -> SubscriptionHandle {
        throw NSError(domain: "StorageProbeHost", code: 0)
    }
    func subscribeLocale(listener: LocaleListener) throws -> LocaleSubscriptionHandle {
        throw NSError(domain: "StorageProbeHost", code: 0)
    }
    func subscribeNotifications(listener: NotificationListener) throws -> NotificationSubscriptionHandle {
        throw NSError(domain: "StorageProbeHost", code: 0)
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
        throw NSError(domain: "StorageProbeHost", code: 0)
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
        throw NSError(domain: "StorageProbeHost", code: 0)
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
        throw NSError(domain: "StorageProbeHost", code: 0)
    }
    func currentNetworkInterfaces() throws -> NetworkInterfacesSnapshot {
        NetworkInterfacesSnapshot(revision: 1, interfaces: [])
    }
    func subscribeNetworkInterfaces(listener: NetworkInterfacesListener) throws -> NetworkInterfacesSubscriptionHandle {
        throw NSError(domain: "StorageProbeHost", code: 0)
    }
    func currentSyncProgress() throws -> SyncProgressSnapshot {
        SyncProgressSnapshot(revision: 1, items: [])
    }
    func subscribeSyncProgress(listener: SyncProgressListener) throws -> SyncProgressSubscriptionHandle {
        throw NSError(domain: "StorageProbeHost", code: 0)
    }
    func notifyNetworkChanged() throws {}
    func notifySystemWake() throws {}
    func subscribeShortcuts(listener: ShortcutsListener) throws -> ShortcutsSubscriptionHandle {
        throw NSError(domain: "StorageProbeHost", code: 0)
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
    func updatePasteRichTextContent(pasteId: Int64, document: RichTextDocument, originalContentHash: String) throws -> PasteEditOutcome { .updated }
    func updatePasteColor(pasteId: Int64, newColorArgb: Int32, originalColorArgb: Int32) throws -> PasteEditOutcome { .updated }
    func prepareRtfTempFile(pasteId: Int64) throws -> String { "" }
    func recordExtractedText(text: String) throws -> PasteWriteOutcome? { nil }
    func updatePasteTextContent(pasteId: Int64, text: String, originalContentHash: String) throws -> PasteEditOutcome { .updated }
    func updatePasteTitle(pasteId: Int64, title: String) throws {}
    func updateSettings(patch: SettingsPatch) throws -> SettingsSnapshot { SettingsStore.defaultSnapshot() }
    func updateShortcut(action: ShortcutAction, keyCodes: [Int32]) throws -> ShortcutUpdateResult {
        .updated(snapshot: CrossPasteFFI.defaultShortcutsSnapshot())
    }
    func updateTagColor(tagId: Int64, color: Int64) throws {}
}
