import AppKit
import CrossPasteFFI
import SwiftUI
import XCTest
@testable import CrossPasteCore

final class SyncProgressAndShimmerTests: XCTestCase {
    func testProgressBarFractionClampingAndKotlinColorToken() {
        XCTAssertEqual(PasteProgressBarMetrics.filledColorArgb, 0xFFC3_FF93)
        XCTAssertEqual(PasteProgressBarMetrics.skeletonBodyCornerRadius, 16)
        XCTAssertEqual(PasteProgressBarMetrics.skeletonBodyPadding, 16)

        XCTAssertEqual(PasteProgressBarMetrics.clampedFraction(-0.5), 0.0)
        XCTAssertEqual(PasteProgressBarMetrics.clampedFraction(0.0), 0.0)
        XCTAssertEqual(PasteProgressBarMetrics.clampedFraction(0.42), 0.42, accuracy: 0.0001)
        XCTAssertEqual(PasteProgressBarMetrics.clampedFraction(1.0), 1.0)
        XCTAssertEqual(PasteProgressBarMetrics.clampedFraction(1.8), 1.0)
        XCTAssertEqual(PasteProgressBarMetrics.clampedFraction(.nan), 0.0)
        XCTAssertEqual(PasteProgressBarMetrics.clampedFraction(.infinity), 0.0)
        XCTAssertEqual(PasteProgressBarMetrics.clampedFraction(-.infinity), 0.0)
    }

    @MainActor
    func testThemeExposesPasteBackgroundAndShimmerColors() {
        let light = CrossPasteTheme.light
        let dark = CrossPasteTheme.dark

        XCTAssertEqual(light.palette.ui.pasteBackground, light.palette.scheme.background)
        XCTAssertEqual(light.palette.ui.pasteShimmerColor, light.palette.scheme.secondaryContainer)
        XCTAssertEqual(dark.palette.ui.pasteBackground, dark.palette.scheme.background)
        XCTAssertEqual(dark.palette.ui.pasteShimmerColor, dark.palette.scheme.secondaryContainer)
        XCTAssertNotEqual(light.palette.ui.pasteBackground, dark.palette.ui.pasteBackground)
        XCTAssertNotEqual(light.palette.ui.pasteShimmerColor, dark.palette.ui.pasteShimmerColor)
    }

    @MainActor
    func testLoadingCardDragSnapshotRendersFullShimmerSkeletonWithAndWithoutProgress() {
        let metrics = SearchWindowMetrics(searchWindowHeight: SearchWindowMetrics.defaultHeight)
        let loadingCard = PasteCardViewModel(
            id: 700,
            createdAtMs: 1_700_000_000_000,
            kind: .file,
            preview: "Archive.zip",
            title: "Archive.zip",
            sourceApp: "Finder",
            sourceIconPath: nil,
            thumbnailPath: nil,
            colorArgb: nil,
            fileCount: 1,
            charCount: nil,
            urlTitle: nil,
            urlRaw: nil,
            primaryFileName: "Archive.zip",
            primaryFilePath: nil,
            externalFolderName: nil,
            isRefFiles: false,
            imageWidth: nil,
            imageHeight: nil,
            richBackgroundArgb: nil,
            richPreviewHtml: nil,
            richPreviewRtf: nil,
            sizeBytes: 12_345_678,
            favorite: false,
            isRemote: true,
            isLoading: true
        )

        for progress in [nil, Float(0.0), Float(0.65), Float(1.0)] {
            let row = PasteCardRowView(
                card: loadingCard,
                index: 0,
                metrics: metrics,
                isSelected: false,
                showTop9: true,
                relativeTime: "Just now",
                syncProgress: progress,
                tags: [],
                onDoubleTap: {},
                onCopy: {},
                onPaste: { _ in },
                onOpenDetail: {},
                onToggleTag: { _ in },
                onDelete: {}
            )

            for scheme in [ColorScheme.light, ColorScheme.dark] {
                let image = row.renderDragSnapshotImage(colorScheme: scheme, displayScale: 2.0)
                XCTAssertNotNil(image, "Expected loading shimmer snapshot for progress=\(String(describing: progress)) scheme=\(scheme)")
                XCTAssertEqual(image?.size.width ?? 0, metrics.cardSize, accuracy: 0.5)
                XCTAssertEqual(image?.size.height ?? 0, metrics.cardSize, accuracy: 0.5)
            }
        }
    }

    @MainActor
    func testHistoryStoreAppliesMonotonicSyncProgressSnapshotsAndClearsOnDeactivate() {
        let store = HistoryStore()
        let probe = SyncProgressProbeHost()

        store.activateSubscription(host: probe)
        XCTAssertTrue(store.syncProgressByPasteId.isEmpty)

        // Revision 1: active transfer at 25% + out-of-range value clamped to 1.0
        store.applySyncProgressSnapshot(
            SyncProgressSnapshot(
                revision: 1,
                items: [
                    PasteSyncProgressItem(pasteId: 10, progress: 0.25),
                    PasteSyncProgressItem(pasteId: 11, progress: 1.4),
                ]
            )
        )
        XCTAssertEqual(store.syncProgress(for: 10), 0.25)
        XCTAssertEqual(store.syncProgress(for: 11), 1.0)

        // Stale revision must be ignored.
        store.applySyncProgressSnapshot(
            SyncProgressSnapshot(
                revision: 1,
                items: [PasteSyncProgressItem(pasteId: 10, progress: 0.9)]
            )
        )
        XCTAssertEqual(store.syncProgress(for: 10), 0.25)

        // Revision 2: transfer 10 advances to 0.75, transfer 11 finishes and disappears.
        store.applySyncProgressSnapshot(
            SyncProgressSnapshot(
                revision: 2,
                items: [PasteSyncProgressItem(pasteId: 10, progress: 0.75)]
            )
        )
        XCTAssertEqual(store.syncProgress(for: 10), 0.75)
        XCTAssertNil(store.syncProgress(for: 11))

        // Deactivating clears progress and ignores subsequent late callbacks.
        store.deactivateSubscription()
        XCTAssertTrue(store.syncProgressByPasteId.isEmpty)
        store.applySyncProgressSnapshot(
            SyncProgressSnapshot(
                revision: 3,
                items: [PasteSyncProgressItem(pasteId: 10, progress: 0.9)]
            )
        )
        XCTAssertTrue(store.syncProgressByPasteId.isEmpty)
    }

    @MainActor
    func testSyncProgressListenerBridgeCoalescesAndStopsAfterInvalidate() async {
        let exp = expectation(description: "Bridge delivers coalesced latest progress")
        var delivered: [SyncProgressSnapshot] = []
        let bridge = SyncProgressListenerBridge { snapshot in
            delivered.append(snapshot)
            if snapshot.revision == 2 {
                exp.fulfill()
            }
        }

        bridge.onSnapshot(snapshot: SyncProgressSnapshot(revision: 1, items: [PasteSyncProgressItem(pasteId: 5, progress: 0.2)]))
        bridge.onSnapshot(snapshot: SyncProgressSnapshot(revision: 2, items: [PasteSyncProgressItem(pasteId: 5, progress: 0.8)]))

        await fulfillment(of: [exp], timeout: 2.0)
        XCTAssertEqual(delivered.last?.revision, 2)
        XCTAssertEqual(delivered.last?.items.first?.progress ?? 0, 0.8, accuracy: 0.0001)

        let countBeforeInvalidate = delivered.count
        bridge.invalidate()
        bridge.onSnapshot(snapshot: SyncProgressSnapshot(revision: 3, items: [PasteSyncProgressItem(pasteId: 5, progress: 1.0)]))
        try? await Task.sleep(nanoseconds: 50_000_000)
        XCTAssertEqual(delivered.count, countBeforeInvalidate)
    }
}

private final class SyncProgressProbeHost: AppHostProtocol, @unchecked Sendable {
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
        throw NSError(domain: "SyncProgressProbeHost", code: 0)
    }
    func runPluginOnPaste(directoryPath: String, pasteId: Int64, actionId: String?) throws -> PluginRunResult {
        PluginRunResult(openedUrl: nil)
    }
    func openServicePluginSettings(directoryPath: String) throws {}
    func restartServicePlugin(directoryPath: String) throws -> PluginListSnapshot {
        PluginListSnapshot(revision: 1, pluginsDirectory: "", plugins: [])
    }
    func addDeviceManually(ip: String, port: UInt16) throws -> AddDeviceOutcome {
        throw NSError(domain: "SyncProgressProbeHost", code: 0)
    }
    func appInstanceId() -> String { "sync-progress-probe" }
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
        throw NSError(domain: "SyncProgressProbeHost", code: 0)
    }
    func pairingV3Reject(sessionId: String) throws -> Bool { false }
    func pairingV3RenewAcceptanceWindow() throws {}
    func pairingV3Restart(sessionId: String, peerAppInstanceId: String) throws -> PairingV3UiResult {
        throw NSError(domain: "SyncProgressProbeHost", code: 0)
    }
    func pairingV3Start(peerAppInstanceId: String) throws -> PairingV3UiResult {
        throw NSError(domain: "SyncProgressProbeHost", code: 0)
    }
    func pairingV3SubmitPin(sessionId: String, pin: String) throws -> PairingV3UiResult {
        throw NSError(domain: "SyncProgressProbeHost", code: 0)
    }
    func pasteSelected(pasteId: Int64, mode: PasteWriteMode) throws -> PasteWriteOutcome {
        PasteWriteOutcome(pasteId: pasteId, writtenToClipboard: true, readyToPaste: true)
    }
    func prepareRtfTempFile(pasteId: Int64) throws -> String { "/tmp/\(pasteId).rtf" }
    func prepareShortcutPaste(kind: ShortcutPasteKind) throws -> PasteWriteOutcome? { nil }
    func queryHistoryPage(query: HistoryQuery) throws -> HistorySnapshot {
        HistorySnapshot(revision: 1, queryGeneration: query.generation, items: [], nextCursor: nil, hasMore: false)
    }
    func recordExtractedText(text: String) throws -> PasteWriteOutcome? { nil }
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
        throw NSError(domain: "SyncProgressProbeHost", code: 0)
    }
    func subscribeHistory(initialQuery: HistoryQuery, listener: HistoryListener) throws -> SubscriptionHandle {
        throw NSError(domain: "SyncProgressProbeHost", code: 0)
    }
    func subscribeLocale(listener: LocaleListener) throws -> LocaleSubscriptionHandle {
        throw NSError(domain: "SyncProgressProbeHost", code: 0)
    }
    func subscribeNotifications(listener: NotificationListener) throws -> NotificationSubscriptionHandle {
        throw NSError(domain: "SyncProgressProbeHost", code: 0)
    }
    func subscribeSavedNotifications(listener: NotificationCenterListener) throws -> NotificationCenterSubscriptionHandle {
        throw NSError(domain: "SyncProgressProbeHost", code: 0)
    }
    func subscribeSettings(listener: SettingsListener) throws -> SettingsSubscriptionHandle {
        throw NSError(domain: "SyncProgressProbeHost", code: 0)
    }
    func currentNetworkInterfaces() throws -> NetworkInterfacesSnapshot {
        NetworkInterfacesSnapshot(revision: 1, interfaces: [])
    }
    func subscribeNetworkInterfaces(listener: NetworkInterfacesListener) throws -> NetworkInterfacesSubscriptionHandle {
        throw NSError(domain: "SyncProgressProbeHost", code: 0)
    }
    func currentSyncProgress() throws -> SyncProgressSnapshot {
        SyncProgressSnapshot(revision: 1, items: [])
    }
    func subscribeSyncProgress(listener: SyncProgressListener) throws -> SyncProgressSubscriptionHandle {
        throw NSError(domain: "SyncProgressProbeHost", code: 0)
    }
    func notifyNetworkChanged() throws {}
    func notifySystemWake() throws {}
    func subscribeShortcuts(listener: ShortcutsListener) throws -> ShortcutsSubscriptionHandle {
        throw NSError(domain: "SyncProgressProbeHost", code: 0)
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
    func updatePasteColor(pasteId: Int64, newColorArgb: Int32, originalColorArgb: Int32) throws -> PasteEditOutcome { .updated }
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
