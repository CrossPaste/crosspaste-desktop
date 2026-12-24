import AppKit
import CrossPasteCore
import CrossPasteFFI
import Foundation
import SwiftUI
import XCTest

private final class LockedBox<T>: @unchecked Sendable {
    private let lock = NSLock()
    private var value: T

    init(_ value: T) {
        self.value = value
    }

    func withLock<R>(_ body: (inout T) -> R) -> R {
        lock.lock()
        defer { lock.unlock() }
        return body(&value)
    }
}

private final class NoOpSubscriptionHandle: SubscriptionHandle, @unchecked Sendable {
    private let lock = NSLock()
    private var _queries: [HistoryQuery] = []
    var onSetQuery: (@Sendable (HistoryQuery) -> Void)?

    var queries: [HistoryQuery] {
        lock.lock()
        defer { lock.unlock() }
        return _queries
    }

    init() {
        super.init(noHandle: .init())
    }

    required init(unsafeFromHandle handle: UInt64) {
        super.init(unsafeFromHandle: handle)
    }

    override func setQuery(query: HistoryQuery) {
        lock.lock()
        _queries.append(query)
        let callback = onSetQuery
        lock.unlock()
        callback?(query)
    }
    override func cancel() {}
    override func isCancelled() -> Bool { false }
}

private final class NoOpDevicesSubscriptionHandle: DevicesSubscriptionHandle, @unchecked Sendable {
    init() {
        super.init(noHandle: .init())
    }

    required init(unsafeFromHandle handle: UInt64) {
        super.init(unsafeFromHandle: handle)
    }

    override func cancel() {}
}

private final class FakeSubscriptionHandle: SubscriptionHandleProtocol, @unchecked Sendable {
    private let lock = NSLock()
    private var _queries: [HistoryQuery] = []
    private var _cancelled = false

    var queries: [HistoryQuery] {
        lock.lock()
        defer { lock.unlock() }
        return _queries
    }

    func setQuery(query: HistoryQuery) {
        lock.lock()
        _queries.append(query)
        lock.unlock()
    }

    func cancel() {
        lock.lock()
        _cancelled = true
        lock.unlock()
    }

    func isCancelled() -> Bool {
        lock.lock()
        defer { lock.unlock() }
        return _cancelled
    }
}

private final class FakeAppHost: AppHostProtocol, @unchecked Sendable {
    private let lock = NSLock()
    var syncStatusValue: SyncStatus = .running(port: 12345)
    var pasteOutcome: Result<PasteWriteOutcome, CrossPasteError> = .success(
        PasteWriteOutcome(pasteId: 1, writtenToClipboard: true, readyToPaste: true)
    )
    var pageHandler: (@Sendable (HistoryQuery) throws -> HistorySnapshot)?
    var shutdownCount = 0
    var lastSubscriptionHandle: FakeSubscriptionHandle?
    var activeSubscriptionHandle: NoOpSubscriptionHandle?
    var lastListener: HistoryListener?
    var lastPasteMode: PasteWriteMode?
    var writtenPasteIds: [Int64] = []
    var currentDevicesSnapshot: DevicesSnapshot = DevicesStore.defaultSnapshot()
    var lastDevicesListener: DevicesListener?
    var startedPairingPeers: [String] = []
    var cancelledPairingSessions: [String] = []
    private var _rejectedPairingSessions: [String] = []
    private var _dismissedPairingSessions: [String] = []
    private var _acceptanceWindowEvents: [String] = []
    private var _qrEvents: [String] = []
    private var _deviceMutationEvents: [String] = []
    private var _onCloseAcceptanceWindow: (@Sendable () -> Void)?
    private var _onUpdateDeviceAllowSend: (@Sendable (String, Bool) -> Void)?
    var ignoredVerifyPeers: [String] = []
    var pairingStartHandler: (@Sendable (String) -> PairingV3UiResult)?

    var deviceMutationEvents: [String] {
        lock.lock()
        defer { lock.unlock() }
        return _deviceMutationEvents
    }

    var onUpdateDeviceAllowSend: (@Sendable (String, Bool) -> Void)? {
        get {
            lock.lock()
            defer { lock.unlock() }
            return _onUpdateDeviceAllowSend
        }
        set {
            lock.lock()
            _onUpdateDeviceAllowSend = newValue
            lock.unlock()
        }
    }

    var rejectedPairingSessions: [String] {
        lock.lock()
        defer { lock.unlock() }
        return _rejectedPairingSessions
    }

    var dismissedPairingSessions: [String] {
        lock.lock()
        defer { lock.unlock() }
        return _dismissedPairingSessions
    }

    var acceptanceWindowEvents: [String] {
        lock.lock()
        defer { lock.unlock() }
        return _acceptanceWindowEvents
    }

    var qrEvents: [String] {
        lock.lock()
        defer { lock.unlock() }
        return _qrEvents
    }

    var onCloseAcceptanceWindow: (@Sendable () -> Void)? {
        get {
            lock.lock()
            defer { lock.unlock() }
            return _onCloseAcceptanceWindow
        }
        set {
            lock.lock()
            _onCloseAcceptanceWindow = newValue
            lock.unlock()
        }
    }

    func appInstanceId() -> String { "test-instance" }

    func copyPaste(pasteId: Int64, mode: PasteWriteMode, updateCreateTime: Bool) throws -> PasteWriteOutcome {
        try pasteSelected(pasteId: pasteId, mode: mode)
    }

    func isRunning() -> Bool { true }

    func pasteSelected(pasteId: Int64, mode: PasteWriteMode) throws -> PasteWriteOutcome {
        lock.lock()
        lastPasteMode = mode
        writtenPasteIds.append(pasteId)
        let result = pasteOutcome
        lock.unlock()
        return try result.get()
    }

    func queryHistoryPage(query: HistoryQuery) throws -> HistorySnapshot {
        if let handler = pageHandler {
            return try handler(query)
        }
        return HistorySnapshot(
            revision: 1,
            queryGeneration: query.generation,
            items: [],
            nextCursor: nil,
            hasMore: false
        )
    }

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

    func shutdown() {
        lock.lock()
        shutdownCount += 1
        lock.unlock()
    }

    func subscribeHistory(initialQuery: HistoryQuery, listener: HistoryListener) throws -> SubscriptionHandle {
        let handle = NoOpSubscriptionHandle()
        lock.lock()
        lastListener = listener
        activeSubscriptionHandle = handle
        lock.unlock()
        return handle
    }

    var tagsValue: [PasteTagViewModel] = []
    var listTagsHandler: (@Sendable () throws -> [PasteTagViewModel])?
    var createTagHandler: (@Sendable (String, Int64) throws -> PasteTagViewModel)?
    var getPasteTagsHandler: (@Sendable (Int64) throws -> [Int64])?
    var togglePasteTagHandler: (@Sendable (Int64, Int64) throws -> [Int64])?
    var deletedPasteIds: [Int64] = []
    var updatedTitles: [(Int64, String)] = []
    var cutPasteIds: [Int64] = []
    var cancelledCutIds: [Int64] = []
    var reorderedTagIds: [[Int64]] = []
    var connectedDevicesValue: [ConnectedDeviceViewModel] = []
    var syncedTargets: [(Int64, String)] = []
    var detailHandler: (@Sendable (Int64) throws -> PasteDetailViewModel)?
    var searchWindowHeightValue: UInt32 = 332

    func searchWindowHeight() -> UInt32 { searchWindowHeightValue }

    func getPasteDetail(pasteId: Int64) throws -> PasteDetailViewModel {
        if let handler = detailHandler {
            return try handler(pasteId)
        }
        return PasteDetailViewModel(
            id: pasteId,
            createdAtMs: 1_700_000_000_000,
            kind: .text,
            title: nil,
            sourceApp: "Notes",
            sourceIconPath: nil,
            fullText: "full detail \(pasteId)",
            html: nil,
            rtf: nil,
            url: nil,
            urlTitle: nil,
            colorArgb: nil,
            imagePath: nil,
            imageWidth: nil,
            imageHeight: nil,
            filePaths: [],
            sizeBytes: 12,
            favorite: false,
            isRemote: false,
            tagIds: []
        )
    }

    func deletePaste(pasteId: Int64) throws {
        lock.lock()
        deletedPasteIds.append(pasteId)
        lock.unlock()
    }

    func listTags() throws -> [PasteTagViewModel] {
        if let handler = listTagsHandler {
            return try handler()
        }
        lock.lock()
        defer { lock.unlock() }
        return tagsValue
    }

    func createTag(name: String, color: Int64) throws -> PasteTagViewModel {
        if let handler = createTagHandler {
            return try handler(name, color)
        }
        lock.lock()
        defer { lock.unlock() }
        let nextId = Int64(tagsValue.count + 1)
        let tag = PasteTagViewModel(id: nextId, name: name, color: color, sortOrder: nextId)
        tagsValue.append(tag)
        return tag
    }

    func renameTag(tagId: Int64, name: String) throws {
        lock.lock()
        defer { lock.unlock() }
        if let idx = tagsValue.firstIndex(where: { $0.id == tagId }) {
            let old = tagsValue[idx]
            tagsValue[idx] = PasteTagViewModel(id: old.id, name: name, color: old.color, sortOrder: old.sortOrder)
        }
    }

    func updateTagColor(tagId: Int64, color: Int64) throws {
        lock.lock()
        defer { lock.unlock() }
        if let idx = tagsValue.firstIndex(where: { $0.id == tagId }) {
            let old = tagsValue[idx]
            tagsValue[idx] = PasteTagViewModel(id: old.id, name: old.name, color: color, sortOrder: old.sortOrder)
        }
    }

    func deleteTag(tagId: Int64) throws {
        lock.lock()
        defer { lock.unlock() }
        tagsValue.removeAll { $0.id == tagId }
    }

    func reorderTags(orderedIds: [Int64]) throws {
        lock.lock()
        defer { lock.unlock() }
        reorderedTagIds.append(orderedIds)
        let byId = Dictionary(uniqueKeysWithValues: tagsValue.map { ($0.id, $0) })
        let reordered = orderedIds.compactMap { byId[$0] }
        if reordered.count == tagsValue.count {
            tagsValue = reordered
        }
    }

    func updatePasteTitle(pasteId: Int64, title: String) throws {
        lock.lock()
        defer { lock.unlock() }
        updatedTitles.append((pasteId, title))
    }

    func cutPaste(pasteId: Int64, undoDelayMs: Int64) throws -> PasteWriteOutcome {
        lock.lock()
        defer { lock.unlock() }
        cutPasteIds.append(pasteId)
        return PasteWriteOutcome(pasteId: pasteId, writtenToClipboard: true, readyToPaste: true)
    }

    func cancelCut(pasteId: Int64) throws {
        lock.lock()
        defer { lock.unlock() }
        cancelledCutIds.append(pasteId)
    }

    func loadPasteForEdit(pasteId: Int64) throws -> PasteEditSession {
        PasteEditSession(
            pasteId: pasteId,
            kind: .text,
            originalContentHash: "hash-\(pasteId)",
            text: "editable text \(pasteId)",
            richDocument: nil,
            htmlBackgroundArgb: nil
        )
    }

    func updatePasteTextContent(
        pasteId: Int64,
        text: String,
        originalContentHash: String
    ) throws -> PasteEditOutcome {
        .updated
    }

    func updatePasteRichTextContent(
        pasteId: Int64,
        document: RichTextDocument,
        originalContentHash: String
    ) throws -> PasteEditOutcome {
        .updated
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

    func listConnectedDevices() throws -> [ConnectedDeviceViewModel] {
        lock.lock()
        defer { lock.unlock() }
        return connectedDevicesValue
    }

    func syncPasteToDevice(pasteId: Int64, targetAppInstanceId: String) throws {
        lock.lock()
        defer { lock.unlock() }
        syncedTargets.append((pasteId, targetAppInstanceId))
    }

    func getPasteTags(pasteId: Int64) throws -> [Int64] {
        if let handler = getPasteTagsHandler {
            return try handler(pasteId)
        }
        return []
    }

    func togglePasteTag(pasteId: Int64, tagId: Int64) throws -> [Int64] {
        if let handler = togglePasteTagHandler {
            return try handler(pasteId, tagId)
        }
        return [tagId]
    }

    func currentLocale() -> LocaleSnapshot {
        LocaleSnapshot(
            locale: "en",
            legacyCode: "en",
            displayName: "English",
            layoutDirection: .leftToRight,
            revision: 1
        )
    }

    func supportedLocales() -> [LocaleInfo] {
        CrossPasteFFI.supportedLocales()
    }

    func setLocale(locale: String) throws -> LocaleSnapshot {
        let all = CrossPasteFFI.supportedLocales()
        guard let matched = all.first(where: { $0.code == locale || $0.legacyCode == locale }) else {
            throw CrossPasteError.InvalidInput(message: "unsupported locale: \(locale)")
        }
        return LocaleSnapshot(
            locale: matched.code,
            legacyCode: matched.legacyCode,
            displayName: matched.displayName,
            layoutDirection: matched.layoutDirection,
            revision: 2
        )
    }

    func subscribeLocale(listener: LocaleListener) throws -> LocaleSubscriptionHandle {
        throw CrossPasteError.HostStopped
    }

    func translate(key: String, args: [TextArg]) -> String {
        translateForLocale(locale: "en", key: key, args: args)
    }

    func formatRelativeTimes(timestampsMs: [Int64]) -> [RelativeTime] {
        timestampsMs.map { _ in RelativeTime(value: nil, unit: .now, label: "just now") }
    }

    func appVersion() -> String { "3.0.0" }

    func isFirstLaunch() -> Bool { false }

    func currentSettings() throws -> SettingsSnapshot {
        MainActor.assumeIsolated { SettingsStore.defaultSnapshot() }
    }

    func shortcutKeyCatalog() -> [ShortcutKeyViewModel] {
        CrossPasteFFI.shortcutKeyCatalog()
    }

    func currentShortcuts() throws -> ShortcutsSnapshot {
        CrossPasteFFI.defaultShortcutsSnapshot()
    }

    func updateShortcut(action: ShortcutAction, keyCodes: [Int32]) throws -> ShortcutUpdateResult {
        .updated(snapshot: CrossPasteFFI.defaultShortcutsSnapshot())
    }

    func subscribeShortcuts(listener: ShortcutsListener) throws -> ShortcutsSubscriptionHandle {
        throw CrossPasteError.HostStopped
    }

    func prepareShortcutPaste(kind: ShortcutPasteKind) throws -> PasteWriteOutcome? {
        nil
    }

    func updateSettings(patch: SettingsPatch) throws -> SettingsSnapshot {
        MainActor.assumeIsolated {
            let store = SettingsStore(allowOfflineMutations: true)
            store.update(patch)
            return store.snapshot
        }
    }

    func subscribeSettings(listener: SettingsListener) throws -> SettingsSubscriptionHandle {
        throw CrossPasteError.HostStopped
    }

    func currentNetworkInterfaces() throws -> NetworkInterfacesSnapshot {
        NetworkInterfacesSnapshot(revision: 1, interfaces: [])
    }

    func subscribeNetworkInterfaces(listener: NetworkInterfacesListener) throws -> NetworkInterfacesSubscriptionHandle {
        throw CrossPasteError.HostStopped
    }

    func currentSyncProgress() throws -> SyncProgressSnapshot {
        SyncProgressSnapshot(revision: 1, items: [])
    }

    func subscribeSyncProgress(listener: SyncProgressListener) throws -> SyncProgressSubscriptionHandle {
        throw CrossPasteError.HostStopped
    }

    func notifyNetworkChanged() throws {}

    func notifySystemWake() throws {}

    func subscribeNotifications(listener: NotificationListener) throws -> NotificationSubscriptionHandle {
        throw CrossPasteError.HostStopped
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
        throw CrossPasteError.HostStopped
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
        throw NSError(domain: "FakeAppHost", code: 0)
    }
    func runPluginOnPaste(directoryPath: String, pasteId: Int64, actionId: String?) throws -> PluginRunResult {
        PluginRunResult(openedUrl: nil)
    }
    func openServicePluginSettings(directoryPath: String) throws {}
    func restartServicePlugin(directoryPath: String) throws -> PluginListSnapshot {
        PluginListSnapshot(revision: 1, pluginsDirectory: "", plugins: [])
    }
    func consumeDroppedContent(payload: DroppedPastePayload) throws -> Int64? { nil }

    func sendNotification(title: String, message: String?, messageType: NotificationMessageType, durationMs: UInt64?) throws {}

    func currentDevices() throws -> DevicesSnapshot {
        lock.lock()
        defer { lock.unlock() }
        return currentDevicesSnapshot
    }

    func subscribeDevices(listener: DevicesListener) throws -> DevicesSubscriptionHandle {
        lock.lock()
        lastDevicesListener = listener
        lock.unlock()
        return NoOpDevicesSubscriptionHandle()
    }

    func refreshAllDevices() throws {}
    func refreshDevice(appInstanceId: String) throws {}
    func refreshNearbyDevices() throws {}
    func pairNearbyDevice(appInstanceId: String) throws {}
    func blockNearbyDevice(appInstanceId: String) throws {}
    func unblockDevice(appInstanceId: String) throws -> Bool { false }
    func addDeviceManually(ip: String, port: UInt16) throws -> AddDeviceOutcome { .added }
    func updateDeviceNoteName(appInstanceId: String, noteName: String) throws {
        lock.lock()
        _deviceMutationEvents.append("note:\(appInstanceId):\(noteName)")
        lock.unlock()
    }
    func updateDeviceAllowSend(appInstanceId: String, allowSend: Bool) throws {
        let hook = onUpdateDeviceAllowSend
        hook?(appInstanceId, allowSend)
        lock.lock()
        _deviceMutationEvents.append("send:\(appInstanceId):\(allowSend)")
        lock.unlock()
    }
    func updateDeviceAllowReceive(appInstanceId: String, allowReceive: Bool) throws {
        lock.lock()
        _deviceMutationEvents.append("recv:\(appInstanceId):\(allowReceive)")
        lock.unlock()
    }
    func removeDevice(appInstanceId: String) throws {}
    func toVerifyDevice(appInstanceId: String) throws {}
    func ignoreVerifyDevice(appInstanceId: String) throws {
        lock.lock()
        ignoredVerifyPeers.append(appInstanceId)
        lock.unlock()
    }
    func pairingV3Start(peerAppInstanceId: String) throws -> PairingV3UiResult {
        lock.lock()
        startedPairingPeers.append(peerAppInstanceId)
        let handler = pairingStartHandler
        lock.unlock()
        if let handler {
            return handler(peerAppInstanceId)
        }
        return .sessionReady(
            sessionId: "sess-\(peerAppInstanceId)",
            tokenGeneration: 1,
            pinExpiresAt: 9_999_999_999,
            peerKeyFingerprintDisplay: "ABCD 1234"
        )
    }
    func pairingV3SubmitPin(sessionId: String, pin: String) throws -> PairingV3UiResult { .error(reason: .failed, recovery: .none) }
    func pairingV3Recover(sessionId: String) throws -> PairingV3UiResult { .error(reason: .failed, recovery: .none) }
    func pairingV3Restart(sessionId: String, peerAppInstanceId: String) throws -> PairingV3UiResult { .error(reason: .failed, recovery: .none) }
    func pairingV3Cancel(sessionId: String) throws -> Bool {
        lock.lock()
        cancelledPairingSessions.append(sessionId)
        lock.unlock()
        return true
    }
    func pairingV3Reject(sessionId: String) throws -> Bool {
        lock.lock()
        _rejectedPairingSessions.append(sessionId)
        lock.unlock()
        return true
    }
    func pairingV3Dismiss(sessionId: String) throws -> Bool {
        lock.lock()
        _dismissedPairingSessions.append(sessionId)
        lock.unlock()
        return true
    }
    func pairingV3OpenAcceptanceWindow() throws {
        lock.lock()
        _acceptanceWindowEvents.append("open")
        lock.unlock()
    }
    func pairingV3RenewAcceptanceWindow() throws {
        lock.lock()
        _acceptanceWindowEvents.append("renew")
        lock.unlock()
    }
    func pairingV3CloseAcceptanceWindow() throws {
        lock.lock()
        let hook = _onCloseAcceptanceWindow
        lock.unlock()
        hook?()
        lock.lock()
        _acceptanceWindowEvents.append("close")
        lock.unlock()
    }
    func pairingQrStart() throws {
        lock.lock()
        _qrEvents.append("start")
        lock.unlock()
    }
    func pairingQrStop() throws {
        lock.lock()
        _qrEvents.append("stop")
        lock.unlock()
    }

    func distinctPasteSources() throws -> [String] { [] }

    func resolveSourceIconPath(source: String) throws -> String? { nil }

    func syncStatus() -> SyncStatus { syncStatusValue }
}

private struct FakePermissionChecker: AccessibilityPermissionChecking {
    let trusted: Bool
    func isAccessibilityTrusted() -> Bool { trusted }
}

private final class RecordingKeystrokeDispatcher: PasteKeystrokeDispatching, @unchecked Sendable {
    private let lock = NSLock()
    private var _count = 0

    var sendCount: Int {
        lock.lock()
        defer { lock.unlock() }
        return _count
    }

    func sendCommandV() {
        lock.lock()
        _count += 1
        lock.unlock()
    }
}

private func makeCard(id: Int64, preview: String = "item") -> PasteCardViewModel {
    PasteCardViewModel(
        id: id,
        createdAtMs: 1_700_000_000_000 + id,
        kind: .text,
        preview: preview,
        title: nil,
        sourceApp: "Notes",
        sourceIconPath: nil,
        thumbnailPath: nil,
        colorArgb: nil,
        fileCount: nil,
        charCount: UInt32(preview.count),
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

final class CrossPasteTests: XCTestCase {
    func testLaunchOptionsParsesMinimizeFlag() {
        XCTAssertFalse(LaunchOptions.parse(arguments: ["CrossPaste"]).startMinimized)
        XCTAssertTrue(LaunchOptions.parse(arguments: ["CrossPaste", "--minimize"]).startMinimized)
        XCTAssertTrue(LaunchOptions.parse(arguments: ["CrossPaste", "--other", "--minimize"]).startMinimized)
    }

    func testColorFormattingExtractsArgbComponentsAndHex() {
        let orangeOpaque = Int32(bitPattern: 0xFFFF_8000)
        let components = ColorFormatting.components(fromArgb: orangeOpaque)
        XCTAssertEqual(components.alpha, 1.0, accuracy: 0.001)
        XCTAssertEqual(components.red, 1.0, accuracy: 0.001)
        XCTAssertEqual(components.green, 128.0 / 255.0, accuracy: 0.001)
        XCTAssertEqual(components.blue, 0.0, accuracy: 0.001)
        XCTAssertEqual(ColorFormatting.hexString(fromArgb: orangeOpaque), "#FF8000")

        let translucent = Int32(bitPattern: 0x8012_3456)
        XCTAssertEqual(ColorFormatting.hexString(fromArgb: translucent), "#80123456")
    }

    func testIMECommandRouterProtectsActiveComposition() {
        let commands: [Selector] = [
            #selector(NSResponder.moveUp(_:)),
            #selector(NSResponder.moveDown(_:)),
            #selector(NSResponder.insertNewline(_:)),
            #selector(NSResponder.cancelOperation(_:)),
        ]
        for selector in commands {
            XCTAssertNil(
                IMECommandRouter.route(selector: selector, hasMarkedText: true, shiftPressed: false),
                "Active IME composition must not be intercepted for \(selector)"
            )
        }

        XCTAssertEqual(
            IMECommandRouter.route(selector: #selector(NSResponder.moveUp(_:)), hasMarkedText: false, shiftPressed: false),
            .moveUp
        )
        XCTAssertEqual(
            IMECommandRouter.route(selector: #selector(NSResponder.moveDown(_:)), hasMarkedText: false, shiftPressed: false),
            .moveDown
        )
        XCTAssertEqual(
            IMECommandRouter.route(selector: #selector(NSResponder.insertNewline(_:)), hasMarkedText: false, shiftPressed: false),
            .submit(primaryOnly: false)
        )
        XCTAssertEqual(
            IMECommandRouter.route(selector: #selector(NSResponder.insertNewline(_:)), hasMarkedText: false, shiftPressed: true),
            .submit(primaryOnly: true)
        )
        XCTAssertEqual(
            IMECommandRouter.route(selector: #selector(NSResponder.cancelOperation(_:)), hasMarkedText: false, shiftPressed: false),
            .cancel
        )
    }

    @MainActor
    func testHistoryStoreDropsStaleGenerationsAndPreservesSelectionById() {
        let store = HistoryStore(pageSize: 20)
        store.updateSearchText("abc")
        let gen = store.currentGeneration

        let snap1 = HistorySnapshot(
            revision: 1,
            queryGeneration: gen,
            items: [makeCard(id: 10, preview: "first"), makeCard(id: 20, preview: "second")],
            nextCursor: HistoryCursor(createdAtMs: 1_700_000_000_020, id: 20),
            hasMore: true
        )
        store.applySnapshot(snap1)
        XCTAssertEqual(store.items.map(\.id), [10, 20])
        XCTAssertEqual(store.selectedPasteId, 10)

        store.select(pasteId: 20)
        XCTAssertEqual(store.selectedPasteId, 20)

        // A stale snapshot from an older generation must be ignored.
        let stale = HistorySnapshot(
            revision: 99,
            queryGeneration: gen - 1,
            items: [makeCard(id: 999, preview: "stale")],
            nextCursor: nil,
            hasMore: false
        )
        store.applySnapshot(stale)
        XCTAssertEqual(store.items.map(\.id), [10, 20])
        XCTAssertEqual(store.selectedPasteId, 20)

        // A newer revision inserting a new item at top must keep id=20 selected.
        let snap2 = HistorySnapshot(
            revision: 2,
            queryGeneration: gen,
            items: [makeCard(id: 30, preview: "newest"), makeCard(id: 10, preview: "first"), makeCard(id: 20, preview: "second")],
            nextCursor: HistoryCursor(createdAtMs: 1_700_000_000_020, id: 20),
            hasMore: true
        )
        store.applySnapshot(snap2)
        XCTAssertEqual(store.items.map(\.id), [30, 10, 20])
        XCTAssertEqual(store.selectedPasteId, 20)
    }

    @MainActor
    func testHistoryStorePaginationDeduplicatesAndStaysContiguousOnLiveRefresh() {
        let store = HistoryStore(pageSize: 2)
        store.submitCurrentQuery()
        let gen = store.currentGeneration

        store.applySnapshot(HistorySnapshot(
            revision: 1,
            queryGeneration: gen,
            items: [makeCard(id: 30), makeCard(id: 20)],
            nextCursor: HistoryCursor(createdAtMs: 1_700_000_000_020, id: 20),
            hasMore: true
        ))

        // Append second page containing an overlapping id (20) and a new id (10).
        store.applyNextPage(
            HistorySnapshot(
                revision: 2,
                queryGeneration: gen,
                items: [makeCard(id: 20), makeCard(id: 10)],
                nextCursor: nil,
                hasMore: false
            ),
            expectedGeneration: gen
        )
        XCTAssertEqual(store.items.map(\.id), [30, 20, 10])
        XCTAssertFalse(store.hasMore)

        // Select id=20 (the last item of page 1).
        store.select(pasteId: 20)
        XCTAssertEqual(store.selectedPasteId, 20)

        // Live refresh adds id=40 at top, pushing id=20 off page 1.
        // The loaded window must remain contiguous [40, 30, 20, 10] and keep id=20 selected.
        store.applySnapshot(HistorySnapshot(
            revision: 3,
            queryGeneration: gen,
            items: [makeCard(id: 40), makeCard(id: 30)],
            nextCursor: HistoryCursor(createdAtMs: 1_700_000_000_030, id: 30),
            hasMore: true
        ))
        XCTAssertEqual(store.items.map(\.id), [40, 30, 20, 10])
        XCTAssertEqual(store.selectedPasteId, 20)
    }

    @MainActor
    func testHistoryStoreGatesSelectedCardWhileQuerySnapshotIsStale() {
        let store = HistoryStore(pageSize: 20)
        store.submitCurrentQuery()
        let gen1 = store.currentGeneration
        XCTAssertFalse(store.isSnapshotCurrent)
        XCTAssertNil(store.selectedCard)

        store.applySnapshot(HistorySnapshot(
            revision: 1,
            queryGeneration: gen1,
            items: [makeCard(id: 10, preview: "alpha")],
            nextCursor: nil,
            hasMore: false
        ))
        XCTAssertTrue(store.isSnapshotCurrent)
        XCTAssertEqual(store.selectedCard?.id, 10)

        // Changing the search text invalidates the displayed snapshot until the new generation arrives.
        store.updateSearchText("beta")
        XCTAssertFalse(store.isSnapshotCurrent)
        XCTAssertNil(store.selectedCard)

        let gen2 = store.currentGeneration
        store.applySnapshot(HistorySnapshot(
            revision: 2,
            queryGeneration: gen2,
            items: [makeCard(id: 20, preview: "beta")],
            nextCursor: nil,
            hasMore: false
        ))
        XCTAssertTrue(store.isSnapshotCurrent)
        XCTAssertEqual(store.selectedCard?.id, 20)
    }

    @MainActor
    func testPasteActionControllerAutoPastesWhenTrustedAndTargetFrontmost() {
        let host = FakeAppHost()
        let dispatcher = RecordingKeystrokeDispatcher()
        let controller = PasteActionController(
            permissionChecker: FakePermissionChecker(trusted: true),
            keystrokeDispatcher: dispatcher,
            focusRestoreDelay: .milliseconds(5),
            focusPollInterval: .milliseconds(5),
            focusRestoreTimeout: .milliseconds(50)
        )

        var order: [String] = []
        let exp = expectation(description: "auto paste completes")

        let accepted = controller.performPaste(
            pasteId: 42,
            mode: .default,
            host: host,
            onBeforeFocusRestore: { order.append("hide") },
            restoreFocus: {
                order.append("focus")
                return true
            },
            isTargetFrontmost: { true },
            onComplete: { result in
                XCTAssertEqual(result, .pastedAutomatically(pasteId: 42))
                order.append("done")
                exp.fulfill()
            }
        )
        XCTAssertTrue(accepted)

        wait(for: [exp], timeout: 2.0)
        XCTAssertEqual(order, ["hide", "focus", "done"])
        XCTAssertEqual(dispatcher.sendCount, 1)
        XCTAssertFalse(controller.isPasteInFlight)
    }

    @MainActor
    func testPasteActionControllerDegradesGracefullyWithoutAccessibilityPermission() {
        let host = FakeAppHost()
        let dispatcher = RecordingKeystrokeDispatcher()
        let controller = PasteActionController(
            permissionChecker: FakePermissionChecker(trusted: false),
            keystrokeDispatcher: dispatcher,
            focusRestoreDelay: .milliseconds(5)
        )

        let exp = expectation(description: "fallback completes")

        controller.performPaste(
            pasteId: 77,
            mode: .primaryOnly,
            host: host,
            onBeforeFocusRestore: {},
            restoreFocus: { true },
            isTargetFrontmost: { true },
            onComplete: { result in
                XCTAssertEqual(result, .copiedManualPasteRequired(pasteId: 77))
                exp.fulfill()
            }
        )

        wait(for: [exp], timeout: 2.0)
        XCTAssertEqual(dispatcher.sendCount, 0)
        XCTAssertEqual(host.lastPasteMode, .primaryOnly)
    }

    @MainActor
    func testPasteActionControllerFallsBackWhenTargetFocusCannotBeConfirmed() {
        let host = FakeAppHost()
        let dispatcher = RecordingKeystrokeDispatcher()
        let controller = PasteActionController(
            permissionChecker: FakePermissionChecker(trusted: true),
            keystrokeDispatcher: dispatcher,
            focusRestoreDelay: .milliseconds(5),
            focusPollInterval: .milliseconds(5),
            focusRestoreTimeout: .milliseconds(25)
        )

        // Case 1: activation request itself fails (missing/terminated target).
        let exp1 = expectation(description: "activation failed fallback")
        controller.performPaste(
            pasteId: 88,
            mode: .default,
            host: host,
            onBeforeFocusRestore: {},
            restoreFocus: { false },
            isTargetFrontmost: { false },
            onComplete: { result in
                XCTAssertEqual(result, .copiedManualPasteRequired(pasteId: 88))
                exp1.fulfill()
            }
        )
        wait(for: [exp1], timeout: 2.0)
        XCTAssertEqual(dispatcher.sendCount, 0)

        // Case 2: activation requested, but user switches away before Cmd+V dispatch.
        let exp2 = expectation(description: "frontmost lost fallback")
        var checkCount = 0
        controller.performPaste(
            pasteId: 89,
            mode: .default,
            host: host,
            onBeforeFocusRestore: {},
            restoreFocus: { true },
            isTargetFrontmost: {
                checkCount += 1
                // Frontmost during initial check, then lost before final dispatch.
                return checkCount == 1
            },
            onComplete: { result in
                XCTAssertEqual(result, .copiedManualPasteRequired(pasteId: 89))
                exp2.fulfill()
            }
        )
        wait(for: [exp2], timeout: 2.0)
        XCTAssertEqual(dispatcher.sendCount, 0)
    }

    @MainActor
    func testPasteActionControllerRejectsOverlappingPasteWhileInFlight() {
        let host = FakeAppHost()
        let dispatcher = RecordingKeystrokeDispatcher()
        let controller = PasteActionController(
            permissionChecker: FakePermissionChecker(trusted: true),
            keystrokeDispatcher: dispatcher,
            focusRestoreDelay: .milliseconds(30),
            focusPollInterval: .milliseconds(5),
            focusRestoreTimeout: .milliseconds(50)
        )

        let exp = expectation(description: "first paste completes")
        let firstAccepted = controller.performPaste(
            pasteId: 21,
            mode: .default,
            host: host,
            onBeforeFocusRestore: {},
            restoreFocus: { true },
            isTargetFrontmost: { true },
            onComplete: { result in
                XCTAssertEqual(result, .pastedAutomatically(pasteId: 21))
                exp.fulfill()
            }
        )
        let secondAccepted = controller.performPaste(
            pasteId: 22,
            mode: .default,
            host: host,
            onBeforeFocusRestore: {},
            restoreFocus: { true },
            isTargetFrontmost: { true },
            onComplete: { _ in
                XCTFail("Overlapping second paste must be rejected while first is in flight")
            }
        )

        XCTAssertTrue(firstAccepted)
        XCTAssertFalse(secondAccepted)

        wait(for: [exp], timeout: 2.0)
        XCTAssertEqual(host.writtenPasteIds, [21])
        XCTAssertEqual(dispatcher.sendCount, 1)
        XCTAssertFalse(controller.isPasteInFlight)
    }

    func testLifecycleControllerHandlesAlreadyRunningAndIdempotentShutdown() {
        let alreadyRunning = AppLifecycleController {
            throw CrossPasteError.AlreadyRunning(runningPid: "4321")
        }
        let exp1 = expectation(description: "already running reported")
        alreadyRunning.start { state in
            if case let .alreadyRunning(pid) = state {
                XCTAssertEqual(pid, "4321")
            } else {
                XCTFail("Expected alreadyRunning state, got \(state)")
            }
            exp1.fulfill()
        }
        wait(for: [exp1], timeout: 2.0)

        let host = FakeAppHost()
        let running = AppLifecycleController { host }
        let exp2 = expectation(description: "running reported")
        running.start { state in
            if case .running = state {
                exp2.fulfill()
            } else {
                XCTFail("Expected running state")
            }
        }
        wait(for: [exp2], timeout: 2.0)

        running.shutdownSynchronously()
        running.shutdownSynchronously()
        XCTAssertEqual(host.shutdownCount, 1)
    }

    @MainActor
    func testCrossPastePanelUsesNonActivatingStyleAndCanBecomeKey() {
        let panel = CrossPastePanel(contentRect: NSRect(x: 0, y: 0, width: 480, height: 540))
        XCTAssertTrue(panel.styleMask.contains(.nonactivatingPanel))
        XCTAssertTrue(panel.canBecomeKey)
        XCTAssertFalse(panel.canBecomeMain)
        XCTAssertTrue(panel.isFloatingPanel)
        XCTAssertFalse(panel.hidesOnDeactivate)
        let popUpMenuLevel = Int(CGWindowLevelForKey(.popUpMenuWindow))
        let dockLevel = Int(CGWindowLevelForKey(.dockWindow))
        XCTAssertEqual(panel.level.rawValue, popUpMenuLevel)
        XCTAssertGreaterThan(panel.level.rawValue, dockLevel)
    }

    @MainActor
    func testPasteCardSingleClickSelectsImmediatelyAndSeparateClicksDoNotPaste() {
        let metrics = SearchWindowMetrics(searchWindowHeight: SearchWindowMetrics.defaultHeight)
        let card = makeCard(id: 901, preview: "Hello world")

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
        let card = makeCard(id: 950, preview: truncatedPreview)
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
        let textCard = makeCard(id: 951, preview: "Snapshot preview text")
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
        let textCard = makeCard(id: 953, preview: "Drag snapshot card")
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
        let card1 = makeCard(id: 911, preview: "First card")
        let card2 = makeCard(id: 912, preview: "Second card")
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

    @MainActor
    func testHistoryStoreHandlesHighFrequencyRevisionBurstInOrder() {
        let store = HistoryStore(pageSize: 50)
        store.submitCurrentQuery()
        let gen = store.currentGeneration

        // Simulate 100 rapid captures arriving in order plus an out-of-order older revision.
        for rev in UInt64(1)...UInt64(100) {
            store.applySnapshot(HistorySnapshot(
                revision: rev,
                queryGeneration: gen,
                items: [makeCard(id: Int64(rev), preview: "burst-\(rev)")],
                nextCursor: nil,
                hasMore: false
            ))
        }
        // Out-of-order older revision must be discarded.
        store.applySnapshot(HistorySnapshot(
            revision: 42,
            queryGeneration: gen,
            items: [makeCard(id: 42, preview: "out-of-order")],
            nextCursor: nil,
            hasMore: false
        ))

        XCTAssertEqual(store.lastAppliedRevision, 100)
        XCTAssertEqual(store.items.map(\.id), [100])
        XCTAssertEqual(store.items.first?.preview, "burst-100")
    }

    @MainActor
    func testOverlappingLoadMoreDuringTailRefreshDefersAndAvoidsGap() async throws {
        let host = FakeAppHost()
        let store = HistoryStore(pageSize: 2)
        store.activateSubscription(host: host)
        let gen = store.currentGeneration

        // Initial loaded window: [50, 40, 30, 20] with more items after 20.
        store.applySnapshot(HistorySnapshot(
            revision: 1,
            queryGeneration: gen,
            items: [makeCard(id: 50), makeCard(id: 40)],
            nextCursor: HistoryCursor(createdAtMs: 1_700_000_000_040, id: 40),
            hasMore: true
        ))
        store.applyNextPage(
            HistorySnapshot(
                revision: 1,
                queryGeneration: gen,
                items: [makeCard(id: 30), makeCard(id: 20)],
                nextCursor: HistoryCursor(createdAtMs: 1_700_000_000_020, id: 20),
                hasMore: true
            ),
            expectedGeneration: gen,
            expectedRevision: 1,
            expectedCursor: HistoryCursor(createdAtMs: 1_700_000_000_040, id: 40)
        )
        XCTAssertEqual(store.items.map(\.id), [50, 40, 30, 20])

        // Database now has backfilled item 35: [50, 40, 35, 30, 20, 10, 5].
        let refreshEntered = DispatchSemaphore(value: 0)
        let releaseRefresh = DispatchSemaphore(value: 0)
        let allRows: [Int64] = [50, 40, 35, 30, 20, 10, 5]

        host.pageHandler = { query in
            if query.after?.id == 40 {
                refreshEntered.signal()
                _ = releaseRefresh.wait(timeout: .now() + .seconds(2))
            }
            let afterId = query.after?.id ?? Int64.max
            let filtered = allRows.filter { $0 < afterId }
            let slice = Array(filtered.prefix(Int(query.limit)))
            let hasMore = filtered.count > slice.count
            let nextCursor = hasMore ? slice.last.map { HistoryCursor(createdAtMs: 1_700_000_000_000 + $0, id: $0) } : nil
            return HistorySnapshot(
                revision: 2,
                queryGeneration: query.generation,
                items: slice.map { makeCard(id: $0) },
                nextCursor: nextCursor,
                hasMore: hasMore
            )
        }

        // Live refresh arrives for rev 2 and starts refreshing the cached tail after 40.
        store.applySnapshot(HistorySnapshot(
            revision: 2,
            queryGeneration: gen,
            items: [makeCard(id: 50), makeCard(id: 40)],
            nextCursor: HistoryCursor(createdAtMs: 1_700_000_000_040, id: 40),
            hasMore: true
        ))
        XCTAssertEqual(refreshEntered.wait(timeout: .now() + .seconds(2)), .success)

        // User scrolls to bottom while tail refresh is in flight.
        store.loadMoreIfNeeded()
        releaseRefresh.signal()

        // Wait until the deferred load-more completes against the reconciled cursor (30).
        for _ in 0..<100 where store.items.map(\.id) != [50, 40, 35, 30, 20, 10] {
            try await Task.sleep(for: .milliseconds(10))
        }

        XCTAssertEqual(store.items.map(\.id), [50, 40, 35, 30, 20, 10])
        XCTAssertTrue(store.hasMore)
    }

    @MainActor
    func testInFlightLoadMoreInvalidatedByLiveRefreshRetriesWithoutTruncationOrGap() async throws {
        let host = FakeAppHost()
        let store = HistoryStore(pageSize: 2)
        store.activateSubscription(host: host)
        let gen = store.currentGeneration

        // Initial loaded window: [50, 40, 30, 20] at rev 1.
        store.applySnapshot(HistorySnapshot(
            revision: 1,
            queryGeneration: gen,
            items: [makeCard(id: 50), makeCard(id: 40)],
            nextCursor: HistoryCursor(createdAtMs: 1_700_000_000_040, id: 40),
            hasMore: true
        ))
        store.applyNextPage(
            HistorySnapshot(
                revision: 1,
                queryGeneration: gen,
                items: [makeCard(id: 30), makeCard(id: 20)],
                nextCursor: HistoryCursor(createdAtMs: 1_700_000_000_020, id: 20),
                hasMore: true
            ),
            expectedGeneration: gen,
            expectedRevision: 1,
            expectedCursor: HistoryCursor(createdAtMs: 1_700_000_000_040, id: 40)
        )

        let staleLoadEntered = DispatchSemaphore(value: 0)
        let releaseStaleLoad = DispatchSemaphore(value: 0)
        let allRows: [Int64] = [50, 40, 35, 30, 20, 10, 5]

        host.pageHandler = { query in
            if query.after?.id == 20 {
                staleLoadEntered.signal()
                _ = releaseStaleLoad.wait(timeout: .now() + .seconds(2))
            }
            let afterId = query.after?.id ?? Int64.max
            let filtered = allRows.filter { $0 < afterId }
            let slice = Array(filtered.prefix(Int(query.limit)))
            let hasMore = filtered.count > slice.count
            let nextCursor = hasMore ? slice.last.map { HistoryCursor(createdAtMs: 1_700_000_000_000 + $0, id: $0) } : nil
            return HistorySnapshot(
                revision: 2,
                queryGeneration: query.generation,
                items: slice.map { makeCard(id: $0) },
                nextCursor: nextCursor,
                hasMore: hasMore
            )
        }

        // Start load-more at rev 1 (cursor 20) BEFORE live refresh arrives.
        store.loadMoreIfNeeded()
        XCTAssertEqual(staleLoadEntered.wait(timeout: .now() + .seconds(2)), .success)

        // Live refresh (rev 2) arrives while rev 1 load-more is still in flight.
        store.applySnapshot(HistorySnapshot(
            revision: 2,
            queryGeneration: gen,
            items: [makeCard(id: 50), makeCard(id: 40)],
            nextCursor: HistoryCursor(createdAtMs: 1_700_000_000_040, id: 40),
            hasMore: true
        ))

        // Release the stale rev-1 load-more (which returns [10, 5]) so it races with tail refresh.
        releaseStaleLoad.signal()

        // Final window must have [50, 40, 35, 30, 20, 10] with no skipped 20 and no truncation.
        for _ in 0..<100 where store.items.map(\.id) != [50, 40, 35, 30, 20, 10] {
            try await Task.sleep(for: .milliseconds(10))
        }

        XCTAssertEqual(store.items.map(\.id), [50, 40, 35, 30, 20, 10])
        XCTAssertTrue(store.hasMore)
    }

    @MainActor
    func testFailedTailRefreshDoesNotAppendFromStaleCursorAndRecoversOnRetry() async throws {
        let host = FakeAppHost()
        let store = HistoryStore(pageSize: 2)
        store.activateSubscription(host: host)
        let gen = store.currentGeneration

        // Initial loaded window: [50, 40, 30, 20] at rev 1.
        store.applySnapshot(HistorySnapshot(
            revision: 1,
            queryGeneration: gen,
            items: [makeCard(id: 50), makeCard(id: 40)],
            nextCursor: HistoryCursor(createdAtMs: 1_700_000_000_040, id: 40),
            hasMore: true
        ))
        store.applyNextPage(
            HistorySnapshot(
                revision: 1,
                queryGeneration: gen,
                items: [makeCard(id: 30), makeCard(id: 20)],
                nextCursor: HistoryCursor(createdAtMs: 1_700_000_000_020, id: 20),
                hasMore: true
            ),
            expectedGeneration: gen,
            expectedRevision: 1,
            expectedCursor: HistoryCursor(createdAtMs: 1_700_000_000_040, id: 40)
        )

        let state = LockedBox<(failFirstRefresh: Bool, queriedAfterIds: [Int64])>((true, []))
        let refreshAttempted = DispatchSemaphore(value: 0)
        let releaseFirstAttempt = DispatchSemaphore(value: 0)
        let allRows: [Int64] = [50, 40, 35, 30, 20, 10, 5]

        host.pageHandler = { query in
            let afterId = query.after?.id ?? Int64.max
            let shouldFail: Bool = state.withLock { box in
                box.queriedAfterIds.append(afterId)
                if box.failFirstRefresh && afterId == 40 {
                    box.failFirstRefresh = false
                    return true
                }
                return false
            }

            if shouldFail {
                refreshAttempted.signal()
                _ = releaseFirstAttempt.wait(timeout: .now() + .seconds(2))
                throw CrossPasteError.Database(message: "transient read error")
            }

            let filtered = allRows.filter { $0 < afterId }
            let slice = Array(filtered.prefix(Int(query.limit)))
            let hasMore = filtered.count > slice.count
            let nextCursor = hasMore ? slice.last.map { HistoryCursor(createdAtMs: 1_700_000_000_000 + $0, id: $0) } : nil
            return HistorySnapshot(
                revision: 2,
                queryGeneration: query.generation,
                items: slice.map { makeCard(id: $0) },
                nextCursor: nextCursor,
                hasMore: hasMore
            )
        }

        // Trigger live refresh (rev 2) that fails on the first tail read after 40.
        store.applySnapshot(HistorySnapshot(
            revision: 2,
            queryGeneration: gen,
            items: [makeCard(id: 50), makeCard(id: 40)],
            nextCursor: HistoryCursor(createdAtMs: 1_700_000_000_040, id: 40),
            hasMore: true
        ))
        XCTAssertEqual(refreshAttempted.wait(timeout: .now() + .seconds(2)), .success)

        // Defer a load-more while the failing refresh is in flight.
        store.loadMoreIfNeeded()
        releaseFirstAttempt.signal()
        try await Task.sleep(for: .milliseconds(40))

        // Must NOT have queried from stale cursor 20 or appended [10, 5].
        let idsAfterFailure = state.withLock { $0.queriedAfterIds }
        XCTAssertFalse(idsAfterFailure.contains(20), "Stale cursor 20 must not be queried after failed tail refresh")
        XCTAssertEqual(store.items.map(\.id), [50, 40, 30, 20])

        // Next load-more reconciles the failed tail refresh first, then loads [20, 10] after 30.
        store.loadMoreIfNeeded()
        for _ in 0..<100 where store.items.map(\.id) != [50, 40, 35, 30, 20, 10] {
            try await Task.sleep(for: .milliseconds(10))
        }

        XCTAssertEqual(store.items.map(\.id), [50, 40, 35, 30, 20, 10])
        XCTAssertTrue(store.hasMore)
    }

    @MainActor
    func testNewSearchIsNotBlockedBehindObsoleteTailReadsAndCancelsRemainingPages() async throws {
        let host = FakeAppHost()
        let store = HistoryStore(pageSize: 2)
        store.activateSubscription(host: host)
        let gen = store.currentGeneration

        // Wait until subscribeHistory attaches the handle.
        for _ in 0..<100 where host.activeSubscriptionHandle == nil {
            try await Task.sleep(for: .milliseconds(5))
        }
        let handle = try XCTUnwrap(host.activeSubscriptionHandle)
        try await Task.sleep(for: .milliseconds(20))

        // Load 4 pages: [80, 70], [60, 50], [40, 30], [20, 10] -> tail refresh needs 3 page reads.
        store.applySnapshot(HistorySnapshot(
            revision: 1,
            queryGeneration: gen,
            items: [makeCard(id: 80), makeCard(id: 70)],
            nextCursor: HistoryCursor(createdAtMs: 1_700_000_000_070, id: 70),
            hasMore: true
        ))
        store.applyNextPage(
            HistorySnapshot(
                revision: 1,
                queryGeneration: gen,
                items: [makeCard(id: 60), makeCard(id: 50)],
                nextCursor: HistoryCursor(createdAtMs: 1_700_000_000_050, id: 50),
                hasMore: true
            ),
            expectedGeneration: gen,
            expectedRevision: 1,
            expectedCursor: HistoryCursor(createdAtMs: 1_700_000_000_070, id: 70)
        )
        store.applyNextPage(
            HistorySnapshot(
                revision: 1,
                queryGeneration: gen,
                items: [makeCard(id: 40), makeCard(id: 30)],
                nextCursor: HistoryCursor(createdAtMs: 1_700_000_000_030, id: 30),
                hasMore: true
            ),
            expectedGeneration: gen,
            expectedRevision: 1,
            expectedCursor: HistoryCursor(createdAtMs: 1_700_000_000_050, id: 50)
        )
        store.applyNextPage(
            HistorySnapshot(
                revision: 1,
                queryGeneration: gen,
                items: [makeCard(id: 20), makeCard(id: 10)],
                nextCursor: nil,
                hasMore: false
            ),
            expectedGeneration: gen,
            expectedRevision: 1,
            expectedCursor: HistoryCursor(createdAtMs: 1_700_000_000_030, id: 30)
        )

        let firstPageEntered = DispatchSemaphore(value: 0)
        let releaseFirstPage = DispatchSemaphore(value: 0)
        let readCounter = LockedBox<Int>(0)

        host.pageHandler = { query in
            let currentCount = readCounter.withLock { count -> Int in
                count += 1
                return count
            }

            if currentCount == 1 {
                firstPageEntered.signal()
                _ = releaseFirstPage.wait(timeout: .now() + .seconds(2))
            }
            let afterId = query.after?.id ?? 70
            let next1 = afterId - 10
            let next2 = afterId - 20
            return HistorySnapshot(
                revision: 2,
                queryGeneration: query.generation,
                items: [makeCard(id: next1), makeCard(id: next2)],
                nextCursor: HistoryCursor(createdAtMs: 1_700_000_000_000 + next2, id: next2),
                hasMore: true
            )
        }

        // Start live tail refresh (blocked on 1st of 3 page reads).
        store.applySnapshot(HistorySnapshot(
            revision: 2,
            queryGeneration: gen,
            items: [makeCard(id: 80), makeCard(id: 70)],
            nextCursor: HistoryCursor(createdAtMs: 1_700_000_000_070, id: 70),
            hasMore: true
        ))
        XCTAssertEqual(firstPageEntered.wait(timeout: .now() + .seconds(2)), .success)

        // Enter a new search term while the 1st tail read is still blocked.
        let searchDelivered = DispatchSemaphore(value: 0)
        handle.onSetQuery = { query in
            if query.searchText == "urgent" {
                searchDelivered.signal()
            }
        }
        store.updateSearchText("urgent")

        // setQuery must reach Rust immediately without waiting for releaseFirstPage!
        XCTAssertEqual(searchDelivered.wait(timeout: .now() + .seconds(1)), .success)

        // Now release the blocked 1st tail read; the remaining 2 obsolete page reads must NOT run.
        releaseFirstPage.signal()
        try await Task.sleep(for: .milliseconds(40))

        let finalReadCount = readCounter.withLock { $0 }
        XCTAssertEqual(finalReadCount, 1, "Obsolete tail refresh must stop immediately after cancellation")
    }

    @MainActor
    func testDeactivateSubscriptionInvalidatesInFlightTailRefresh() async throws {
        let host = FakeAppHost()
        let store = HistoryStore(pageSize: 2)
        store.activateSubscription(host: host)
        let gen = store.currentGeneration

        store.applySnapshot(HistorySnapshot(
            revision: 1,
            queryGeneration: gen,
            items: [makeCard(id: 50), makeCard(id: 40)],
            nextCursor: HistoryCursor(createdAtMs: 1_700_000_000_040, id: 40),
            hasMore: true
        ))
        store.applyNextPage(
            HistorySnapshot(
                revision: 1,
                queryGeneration: gen,
                items: [makeCard(id: 30), makeCard(id: 20)],
                nextCursor: HistoryCursor(createdAtMs: 1_700_000_000_020, id: 20),
                hasMore: true
            ),
            expectedGeneration: gen,
            expectedRevision: 1,
            expectedCursor: HistoryCursor(createdAtMs: 1_700_000_000_040, id: 40)
        )

        let refreshEntered = DispatchSemaphore(value: 0)
        let releaseRefresh = DispatchSemaphore(value: 0)

        host.pageHandler = { query in
            refreshEntered.signal()
            _ = releaseRefresh.wait(timeout: .now() + .seconds(2))
            return HistorySnapshot(
                revision: 2,
                queryGeneration: query.generation,
                items: [makeCard(id: 35), makeCard(id: 30)],
                nextCursor: HistoryCursor(createdAtMs: 1_700_000_000_030, id: 30),
                hasMore: true
            )
        }

        store.applySnapshot(HistorySnapshot(
            revision: 2,
            queryGeneration: gen,
            items: [makeCard(id: 50), makeCard(id: 40)],
            nextCursor: HistoryCursor(createdAtMs: 1_700_000_000_040, id: 40),
            hasMore: true
        ))
        XCTAssertEqual(refreshEntered.wait(timeout: .now() + .seconds(2)), .success)
        let itemsBeforeClose = store.items.map(\.id)

        // Close panel / deactivate subscription while tail refresh is in flight.
        store.deactivateSubscription()
        releaseRefresh.signal()
        try await Task.sleep(for: .milliseconds(50))

        // Closed store must not be mutated by the invalidated tail refresh.
        XCTAssertFalse(store.isSubscribed)
        XCTAssertEqual(store.items.map(\.id), itemsBeforeClose)
    }

    func testSearchWindowMetricsMatchKotlinDesktopAppSizeOneToOne() {
        let defaults = SearchWindowMetrics()
        XCTAssertEqual(defaults.windowHeight, 332)
        XCTAssertEqual(defaults.cardSize, 252)
        XCTAssertEqual(defaults.cardTitleHeight, 60, accuracy: 0.01)
        XCTAssertEqual(defaults.cardContentHeight, 192, accuracy: 0.01)

        // Clamping matches Kotlin MIN_SEARCH_WINDOW_HEIGHT (250) and MAX_SEARCH_WINDOW_HEIGHT (420).
        XCTAssertEqual(SearchWindowMetrics(searchWindowHeight: 100).windowHeight, 250)
        XCTAssertEqual(SearchWindowMetrics(searchWindowHeight: 999).windowHeight, 420)

        // Bottom-docked full-width frame on a 1920x1080 secondary display offset at (1440, 0).
        let frame = SearchWindowMetrics.bottomDockedFrame(
            screenFrame: NSRect(x: 1440, y: 0, width: 1920, height: 1080),
            searchWindowHeight: 332
        )
        XCTAssertEqual(frame, NSRect(x: 1440, y: 0, width: 1920, height: 332))
    }

    func testSearchWindowMetricsScaleCardTitleAndTimeTypographyProportionally() {
        let defaults = SearchWindowMetrics()
        XCTAssertEqual(defaults.cardTitleFontSize, 15, accuracy: 0.01)
        XCTAssertEqual(defaults.cardTimeFontSize, 12, accuracy: 0.01)
        XCTAssertEqual(defaults.cardTitleSpacing, 2, accuracy: 0.01)
        XCTAssertEqual(defaults.cardTitleEditorHeight, 21, accuracy: 0.01)

        for height in [SearchWindowMetrics.minHeight, 290, SearchWindowMetrics.defaultHeight, 380, SearchWindowMetrics.maxHeight] {
            let m = SearchWindowMetrics(searchWindowHeight: height)
            let expectedScale = m.cardTitleHeight / SearchWindowMetrics.defaultCardTitleHeight
            XCTAssertEqual(m.cardTitleFontSize, 15 * expectedScale, accuracy: 0.01)
            XCTAssertEqual(m.cardTimeFontSize, 12 * expectedScale, accuracy: 0.01)
            XCTAssertEqual(m.cardTitleSpacing, 2 * expectedScale, accuracy: 0.01)
            XCTAssertGreaterThan(m.cardTitleEditorHeight, m.cardTitleFontSize)
            XCTAssertLessThan(m.cardTitleEditorHeight + m.cardTimeFontSize, m.cardTitleHeight)
        }

        let tall = SearchWindowMetrics(searchWindowHeight: SearchWindowMetrics.maxHeight)
        XCTAssertEqual(tall.cardTitleFontSize, 15 * (340.0 / 252.0), accuracy: 0.01)
        XCTAssertEqual(tall.cardTimeFontSize, 12 * (340.0 / 252.0), accuracy: 0.01)
        XCTAssertGreaterThan(tall.cardTitleFontSize, defaults.cardTitleFontSize)
        XCTAssertGreaterThan(tall.cardTimeFontSize, defaults.cardTimeFontSize)
        XCTAssertGreaterThan(tall.cardTitleEditorHeight, defaults.cardTitleEditorHeight)
    }

    @MainActor
    func testHistoryStoreFiltersByKindAndTagOpensDetailAndDeletesPaste() async throws {
        let host = FakeAppHost()
        host.tagsValue = [PasteTagViewModel(id: 7, name: "Work", color: 0xFF3B_82F6, sortOrder: 1)]
        let store = HistoryStore(pageSize: 10)
        store.activateSubscription(host: host)
        try await Task.sleep(for: .milliseconds(40))

        XCTAssertEqual(store.tags.map(\.name), ["Work"])

        store.selectKind(.image)
        store.toggleTagFilter(7)
        try await Task.sleep(for: .milliseconds(40))

        let lastQuery = host.activeSubscriptionHandle?.queries.last
        XCTAssertEqual(lastQuery?.kindFilter, [.image])
        XCTAssertEqual(lastQuery?.tagId, 7)

        store.openDetail(pasteId: 42)
        try await Task.sleep(for: .milliseconds(40))
        XCTAssertEqual(store.activeDetail?.id, 42)
        XCTAssertEqual(store.activeDetail?.fullText, "full detail 42")

        store.deletePaste(pasteId: 42)
        try await Task.sleep(for: .milliseconds(40))
        XCTAssertEqual(host.deletedPasteIds, [42])
        XCTAssertNil(store.activeDetail)
    }

    func testPanelKeyShortcutRouterProtectsTextEditingAndIgnoresCapsLock() {
        // Cmd+Backspace must not delete history while editing text in search field or popover.
        XCTAssertNil(PanelKeyShortcutRouter.route(
            modifierFlags: [.command],
            keyCode: 51,
            charactersIgnoringModifiers: "\u{7f}",
            isEditingText: true,
            hasMarkedText: false,
            hasAttachedSheet: false,
            isPanelKeyWindow: true
        ))
        XCTAssertEqual(
            PanelKeyShortcutRouter.route(
                modifierFlags: [.command],
                keyCode: 51,
                charactersIgnoringModifiers: "\u{7f}",
                isEditingText: false,
                hasMarkedText: false,
                hasAttachedSheet: false,
                isPanelKeyWindow: true
            ),
            .deleteSelected
        )

        // Caps Lock must not break Ctrl+1..9 or Top-9 badge visibility.
        XCTAssertTrue(PanelKeyShortcutRouter.shouldShowTop9Badges(modifierFlags: [.control, .capsLock]))
        XCTAssertEqual(
            PanelKeyShortcutRouter.route(
                modifierFlags: [.control, .capsLock],
                keyCode: 18,
                charactersIgnoringModifiers: "1",
                isEditingText: true,
                hasMarkedText: false,
                hasAttachedSheet: false,
                isPanelKeyWindow: true
            ),
            .quickPaste(index: 0)
        )

        // Sheet or active IME composition suppresses panel shortcuts.
        XCTAssertNil(PanelKeyShortcutRouter.route(
            modifierFlags: [.control],
            keyCode: 18,
            charactersIgnoringModifiers: "1",
            isEditingText: true,
            hasMarkedText: true,
            hasAttachedSheet: false,
            isPanelKeyWindow: true
        ))
        XCTAssertNil(PanelKeyShortcutRouter.route(
            modifierFlags: [.command],
            keyCode: 16,
            charactersIgnoringModifiers: "y",
            isEditingText: false,
            hasMarkedText: false,
            hasAttachedSheet: true,
            isPanelKeyWindow: true
        ))
    }

    @MainActor
    func testInFlightDetailDoesNotWriteBackAfterDeactivateSubscription() async throws {
        let host = FakeAppHost()
        let detailEntered = DispatchSemaphore(value: 0)
        let releaseDetail = DispatchSemaphore(value: 0)
        host.detailHandler = { pasteId in
            detailEntered.signal()
            _ = releaseDetail.wait(timeout: .now() + .seconds(2))
            return PasteDetailViewModel(
                id: pasteId,
                createdAtMs: 1_700_000_000_000,
                kind: .text,
                title: nil,
                sourceApp: "Notes",
                sourceIconPath: nil,
                fullText: "late detail",
                html: nil,
                rtf: nil,
                url: nil,
                urlTitle: nil,
                colorArgb: nil,
                imagePath: nil,
                imageWidth: nil,
                imageHeight: nil,
                filePaths: [],
                sizeBytes: 11,
                favorite: false,
                isRemote: false,
                tagIds: []
            )
        }

        let store = HistoryStore(pageSize: 10)
        store.activateSubscription(host: host)
        try await Task.sleep(for: .milliseconds(30))

        store.openDetail(pasteId: 42)
        XCTAssertEqual(detailEntered.wait(timeout: .now() + .seconds(2)), .success)

        store.deactivateSubscription()
        releaseDetail.signal()
        try await Task.sleep(for: .milliseconds(50))

        XCTAssertNil(store.activeDetail)
        XCTAssertFalse(store.isLoadingDetail)
    }

    @MainActor
    func testSlowDetailReadDoesNotBlockSearchSubmission() async throws {
        let host = FakeAppHost()
        let detailEntered = DispatchSemaphore(value: 0)
        let releaseDetail = DispatchSemaphore(value: 0)
        let queryArrived = DispatchSemaphore(value: 0)
        host.detailHandler = { pasteId in
            detailEntered.signal()
            _ = releaseDetail.wait(timeout: .now() + .seconds(2))
            return PasteDetailViewModel(
                id: pasteId,
                createdAtMs: 1_700_000_000_000,
                kind: .text,
                title: nil,
                sourceApp: nil,
                sourceIconPath: nil,
                fullText: "slow",
                html: nil,
                rtf: nil,
                url: nil,
                urlTitle: nil,
                colorArgb: nil,
                imagePath: nil,
                imageWidth: nil,
                imageHeight: nil,
                filePaths: [],
                sizeBytes: 4,
                favorite: false,
                isRemote: false,
                tagIds: []
            )
        }

        let store = HistoryStore(pageSize: 10)
        store.activateSubscription(host: host)
        try await Task.sleep(for: .milliseconds(30))
        host.activeSubscriptionHandle?.onSetQuery = { query in
            if query.searchText == "fast" {
                queryArrived.signal()
            }
        }

        store.openDetail(pasteId: 42)
        XCTAssertEqual(detailEntered.wait(timeout: .now() + .seconds(2)), .success)

        store.updateSearchText("fast")
        XCTAssertEqual(queryArrived.wait(timeout: .now() + .seconds(1)), .success)
        releaseDetail.signal()
    }

    @MainActor
    func testBlankRenameTagIsRejectedWithoutDeletingTag() async throws {
        let host = FakeAppHost()
        host.tagsValue = [PasteTagViewModel(id: 7, name: "Work", color: 0xFF3B_82F6, sortOrder: 1)]
        let store = HistoryStore(pageSize: 10)
        store.activateSubscription(host: host)
        try await Task.sleep(for: .milliseconds(30))

        store.renameTag(tagId: 7, name: "   ")
        try await Task.sleep(for: .milliseconds(40))

        XCTAssertEqual(host.tagsValue.map(\.name), ["Work"])
        XCTAssertEqual(store.tags.map(\.name), ["Work"])
    }

    @MainActor
    func testFloatingPanelControllerAppliesExactBottomDockedFrameAcrossHeights() {
        let host = FakeAppHost()
        let lifecycle = AppLifecycleController(hostFactory: { host })
        let store = HistoryStore(pageSize: 10)
        let controller = FloatingPanelController(
            store: store,
            lifecycle: lifecycle,
            permissionChecker: FakePermissionChecker(trusted: true)
        )
        let screen = NSRect(x: 0, y: 0, width: 1920, height: 1080)

        for height in [CGFloat(250), CGFloat(332), CGFloat(420)] {
            controller.applyBottomDockedFrame(screenFrame: screen, height: height)
            XCTAssertEqual(
                controller.panelFrame,
                NSRect(x: 0, y: 0, width: 1920, height: height)
            )
        }
    }

    @MainActor
    func testStaleTagRefreshDoesNotOverwriteDeletedTag() async throws {
        let host = FakeAppHost()
        let initialTag = PasteTagViewModel(id: 7, name: "Work", color: 0xFF3B_82F6, sortOrder: 1)
        host.tagsValue = [initialTag]

        let firstReadEntered = DispatchSemaphore(value: 0)
        let releaseFirstRead = DispatchSemaphore(value: 0)
        let callCount = LockedBox(0)

        host.listTagsHandler = {
            let call = callCount.withLock { count -> Int in
                count += 1
                return count
            }
            if call == 1 {
                firstReadEntered.signal()
                _ = releaseFirstRead.wait(timeout: .now() + .seconds(2))
                return [initialTag]
            }
            return host.tagsValue
        }

        let store = HistoryStore(pageSize: 10)
        store.activateSubscription(host: host)
        XCTAssertEqual(firstReadEntered.wait(timeout: .now() + .seconds(2)), .success)

        // Delete the tag while the initial refresh is still in flight.
        store.deleteTag(tagId: 7)
        releaseFirstRead.signal()
        try await Task.sleep(for: .milliseconds(80))

        XCTAssertTrue(store.tags.isEmpty)
    }

    @MainActor
    func testDeletingPasteCancelsInFlightDetailPreview() async throws {
        let host = FakeAppHost()
        let detailEntered = DispatchSemaphore(value: 0)
        let releaseDetail = DispatchSemaphore(value: 0)
        host.detailHandler = { pasteId in
            detailEntered.signal()
            _ = releaseDetail.wait(timeout: .now() + .seconds(2))
            return PasteDetailViewModel(
                id: pasteId,
                createdAtMs: 1_700_000_000_000,
                kind: .text,
                title: nil,
                sourceApp: "Notes",
                sourceIconPath: nil,
                fullText: "deleted detail",
                html: nil,
                rtf: nil,
                url: nil,
                urlTitle: nil,
                colorArgb: nil,
                imagePath: nil,
                imageWidth: nil,
                imageHeight: nil,
                filePaths: [],
                sizeBytes: 14,
                favorite: false,
                isRemote: false,
                tagIds: []
            )
        }

        let store = HistoryStore(pageSize: 10)
        store.activateSubscription(host: host)
        try await Task.sleep(for: .milliseconds(30))

        store.openDetail(pasteId: 42)
        XCTAssertEqual(detailEntered.wait(timeout: .now() + .seconds(2)), .success)

        store.deletePaste(pasteId: 42)
        releaseDetail.signal()
        try await Task.sleep(for: .milliseconds(80))

        XCTAssertEqual(host.deletedPasteIds, [42])
        XCTAssertNil(store.activeDetail)
        XCTAssertFalse(store.isLoadingDetail)
    }

    @MainActor
    func testFailedTagCreateDoesNotDropEarlierSuccessfulTagRefresh() async throws {
        let host = FakeAppHost()
        let existing = PasteTagViewModel(id: 7, name: "Work", color: 0xFF3B_82F6, sortOrder: 1)
        host.tagsValue = [existing]

        let refreshEntered = DispatchSemaphore(value: 0)
        let releaseRefresh = DispatchSemaphore(value: 0)
        host.listTagsHandler = {
            refreshEntered.signal()
            _ = releaseRefresh.wait(timeout: .now() + .seconds(2))
            return [existing]
        }
        host.createTagHandler = { _, _ in
            throw CrossPasteError.Database(message: "simulated failure")
        }

        let store = HistoryStore(pageSize: 10)
        store.activateSubscription(host: host)
        XCTAssertEqual(refreshEntered.wait(timeout: .now() + .seconds(2)), .success)

        // Enqueue a failing createTag while initial refreshTags is still in flight.
        store.createTag(name: "Broken", color: 0)
        releaseRefresh.signal()
        try await Task.sleep(for: .milliseconds(80))

        XCTAssertEqual(store.tags.map(\.id), [7])
    }

    @MainActor
    func testRapidPasteTagTogglesExecuteInOrderOnDetail() async throws {
        let host = FakeAppHost()
        let linked = LockedBox<[Int64]>([])
        host.togglePasteTagHandler = { _, tagId in
            linked.withLock { ids in
                if let idx = ids.firstIndex(of: tagId) {
                    ids.remove(at: idx)
                } else {
                    ids.append(tagId)
                }
                return ids
            }
        }

        let store = HistoryStore(pageSize: 10)
        store.activateSubscription(host: host)
        try await Task.sleep(for: .milliseconds(30))

        store.openDetail(pasteId: 42)
        try await Task.sleep(for: .milliseconds(40))
        XCTAssertEqual(store.activeDetail?.id, 42)

        store.togglePasteTag(pasteId: 42, tagId: 1)
        store.togglePasteTag(pasteId: 42, tagId: 2)
        try await Task.sleep(for: .milliseconds(80))

        XCTAssertEqual(store.activeDetail?.tagIds, [1, 2])
    }

    @MainActor
    func testReopeningDetailWhileTagToggleInFlightReflectsCommittedTag() async throws {
        let host = FakeAppHost()
        let toggleEntered = DispatchSemaphore(value: 0)
        let releaseToggle = DispatchSemaphore(value: 0)
        let storedTags = LockedBox<[Int64]>([])

        host.togglePasteTagHandler = { _, tagId in
            toggleEntered.signal()
            _ = releaseToggle.wait(timeout: .now() + .seconds(2))
            return storedTags.withLock { ids in
                ids.append(tagId)
                return ids
            }
        }
        host.detailHandler = { pasteId in
            let snapshotTags = storedTags.withLock { $0 }
            return PasteDetailViewModel(
                id: pasteId,
                createdAtMs: 1_700_000_000_000,
                kind: .text,
                title: nil,
                sourceApp: "Notes",
                sourceIconPath: nil,
                fullText: "reopened detail",
                html: nil,
                rtf: nil,
                url: nil,
                urlTitle: nil,
                colorArgb: nil,
                imagePath: nil,
                imageWidth: nil,
                imageHeight: nil,
                filePaths: [],
                sizeBytes: 15,
                favorite: false,
                isRemote: false,
                tagIds: snapshotTags
            )
        }

        let store = HistoryStore(pageSize: 10)
        store.activateSubscription(host: host)
        try await Task.sleep(for: .milliseconds(30))

        store.openDetail(pasteId: 42)
        try await Task.sleep(for: .milliseconds(40))

        // Start a tag toggle, close the detail, and immediately reopen before the toggle commits.
        store.togglePasteTag(pasteId: 42, tagId: 7)
        XCTAssertEqual(toggleEntered.wait(timeout: .now() + .seconds(2)), .success)

        store.closeDetail()
        store.openDetail(pasteId: 42)
        try await Task.sleep(for: .milliseconds(40))
        // Reopened detail initially read stale pre-commit tags ([]).
        XCTAssertEqual(store.activeDetail?.tagIds, [])

        // Once the in-flight toggle commits, the reopened detail must update to [7].
        releaseToggle.signal()
        try await Task.sleep(for: .milliseconds(80))
        XCTAssertEqual(store.activeDetail?.tagIds, [7])
    }

    @MainActor
    func testReopeningPanelWhileTagToggleInFlightReflectsCommittedTag() async throws {
        let host = FakeAppHost()
        let toggleEntered = DispatchSemaphore(value: 0)
        let releaseToggle = DispatchSemaphore(value: 0)
        let storedTags = LockedBox<[Int64]>([])

        host.togglePasteTagHandler = { _, tagId in
            toggleEntered.signal()
            _ = releaseToggle.wait(timeout: .now() + .seconds(2))
            return storedTags.withLock { ids in
                ids.append(tagId)
                return ids
            }
        }
        host.detailHandler = { pasteId in
            let snapshotTags = storedTags.withLock { $0 }
            return PasteDetailViewModel(
                id: pasteId,
                createdAtMs: 1_700_000_000_000,
                kind: .text,
                title: nil,
                sourceApp: "Notes",
                sourceIconPath: nil,
                fullText: "panel reopened detail",
                html: nil,
                rtf: nil,
                url: nil,
                urlTitle: nil,
                colorArgb: nil,
                imagePath: nil,
                imageWidth: nil,
                imageHeight: nil,
                filePaths: [],
                sizeBytes: 21,
                favorite: false,
                isRemote: false,
                tagIds: snapshotTags
            )
        }

        let store = HistoryStore(pageSize: 10)
        store.activateSubscription(host: host)
        try await Task.sleep(for: .milliseconds(30))

        store.togglePasteTag(pasteId: 42, tagId: 7)
        XCTAssertEqual(toggleEntered.wait(timeout: .now() + .seconds(2)), .success)

        // Close the entire history panel, reopen it, and preview the same item before commit.
        store.deactivateSubscription()
        store.activateSubscription(host: host)
        store.openDetail(pasteId: 42)
        try await Task.sleep(for: .milliseconds(40))
        XCTAssertEqual(store.activeDetail?.tagIds, [])

        releaseToggle.signal()
        try await Task.sleep(for: .milliseconds(80))
        XCTAssertEqual(store.activeDetail?.tagIds, [7])
    }

    @MainActor
    func testPasteTagCheckmarkStateLoadsTogglesAndDeletes() async throws {
        let host = FakeAppHost()
        host.tagsValue = [
            PasteTagViewModel(id: 1, name: "Work", color: 0xFF2196F3, sortOrder: 0),
            PasteTagViewModel(id: 2, name: "Pin", color: 0xFF4CAF50, sortOrder: 1),
        ]
        host.getPasteTagsHandler = { pasteId in
            pasteId == 42 ? [1] : []
        }
        host.togglePasteTagHandler = { _, tagId in
            tagId == 2 ? [1, 2] : [2]
        }

        let store = HistoryStore(pageSize: 10)
        store.activateSubscription(host: host)
        try await Task.sleep(for: .milliseconds(30))

        XCTAssertEqual(store.pasteTagsState(for: 42), .loading)
        XCTAssertNil(store.linkedTagIds(for: 42))

        store.loadPasteTagsIfNeeded(pasteId: 42)
        try await Task.sleep(for: .milliseconds(40))
        XCTAssertEqual(store.pasteTagsState(for: 42), .loaded([1]))
        XCTAssertEqual(store.linkedTagIds(for: 42), [1])

        store.togglePasteTag(pasteId: 42, tagId: 2)
        try await Task.sleep(for: .milliseconds(40))
        XCTAssertEqual(store.pasteTagsState(for: 42), .loaded([1, 2]))

        store.deleteTag(tagId: 1)
        try await Task.sleep(for: .milliseconds(40))
        XCTAssertEqual(store.pasteTagsState(for: 42), .loaded([2]))

        store.deactivateSubscription()
        XCTAssertEqual(store.pasteTagsState(for: 42), .loading)
        XCTAssertNil(store.linkedTagIds(for: 42))
    }

    @MainActor
    func testPasteTagLoadFailureTransitionsToFailedAndRecoversOnRetry() async throws {
        let host = FakeAppHost()
        let shouldFail = LockedBox<Bool>(true)
        host.getPasteTagsHandler = { _ in
            if shouldFail.withLock({ $0 }) {
                throw NSError(domain: "CrossPasteTests", code: 1)
            }
            return [1]
        }

        let store = HistoryStore(pageSize: 10)
        store.activateSubscription(host: host)
        try await Task.sleep(for: .milliseconds(30))

        store.loadPasteTagsIfNeeded(pasteId: 42)
        try await Task.sleep(for: .milliseconds(40))
        XCTAssertEqual(store.pasteTagsState(for: 42), .failed)
        XCTAssertNil(store.linkedTagIds(for: 42))

        shouldFail.withLock { $0 = false }
        store.loadPasteTagsIfNeeded(pasteId: 42, forceRetry: true)
        try await Task.sleep(for: .milliseconds(40))
        XCTAssertEqual(store.pasteTagsState(for: 42), .loaded([1]))
    }

    @MainActor
    func testPasteTagLoadDoesNotPublishHistoryStoreObjectWillChangeButNotifiesObserver() async throws {
        let host = FakeAppHost()
        let callCount = LockedBox<Int>(0)
        host.getPasteTagsHandler = { _ in
            callCount.withLock { $0 += 1 }
            return [3, 5]
        }

        let store = HistoryStore(pageSize: 10)
        store.activateSubscription(host: host)
        try await Task.sleep(for: .milliseconds(30))

        var storePublishes = 0
        let cancellable = store.objectWillChange.sink { _ in
            storePublishes += 1
        }
        defer { cancellable.cancel() }

        var observedStates: [PasteTagsLoadState] = []
        let observerToken = store.observePasteTags(for: 42) { state in
            observedStates.append(state)
        }
        defer { store.removePasteTagsObserver(observerToken) }

        store.loadPasteTagsIfNeeded(pasteId: 42)
        try await Task.sleep(for: .milliseconds(40))

        XCTAssertEqual(callCount.withLock { $0 }, 1)
        XCTAssertEqual(store.pasteTagsState(for: 42), .loaded([3, 5]))
        XCTAssertEqual(observedStates, [.loaded([3, 5])])
        XCTAssertEqual(
            storePublishes,
            0,
            "Loading per-card tag memberships must not trigger HistoryStore.objectWillChange"
        )
    }

    func testSearchWindowKeyRouter5ZoneTabAndArrows() {
        // Forward Tab cycle: searchInput -> typeFilter -> tagBar -> settings -> pasteList -> searchInput
        XCTAssertEqual(
            SearchWindowKeyRouter.resolve(
                phase: .preview,
                state: SearchKeyState(zone: .searchInput),
                stroke: SearchKeyStroke(key: .tab)
            ),
            .focusTypeFilter
        )
        XCTAssertEqual(
            SearchWindowKeyRouter.resolve(
                phase: .preview,
                state: SearchKeyState(zone: .typeFilter),
                stroke: SearchKeyStroke(key: .tab)
            ),
            .focusTagBar
        )
        XCTAssertEqual(
            SearchWindowKeyRouter.resolve(
                phase: .preview,
                state: SearchKeyState(zone: .tagBar),
                stroke: SearchKeyStroke(key: .tab)
            ),
            .focusSettings
        )
        XCTAssertEqual(
            SearchWindowKeyRouter.resolve(
                phase: .preview,
                state: SearchKeyState(zone: .settings),
                stroke: SearchKeyStroke(key: .tab)
            ),
            .focusPasteList
        )
        XCTAssertEqual(
            SearchWindowKeyRouter.resolve(
                phase: .preview,
                state: SearchKeyState(zone: .pasteList),
                stroke: SearchKeyStroke(key: .tab)
            ),
            .focusSearchInput
        )

        // Reverse Shift+Tab from settings enters tagBar at its right end ("+" chip).
        XCTAssertEqual(
            SearchWindowKeyRouter.resolve(
                phase: .preview,
                state: SearchKeyState(zone: .settings),
                stroke: SearchKeyStroke(key: .tab, isShiftPressed: true)
            ),
            .focusTagBarEnd
        )

        // Right arrow in searchInput only leaves to typeFilter when caret is at end with no modifiers.
        XCTAssertEqual(
            SearchWindowKeyRouter.resolve(
                phase: .preview,
                state: SearchKeyState(zone: .searchInput, isSearchCaretAtEnd: true),
                stroke: SearchKeyStroke(key: .right)
            ),
            .focusTypeFilter
        )
        XCTAssertNil(
            SearchWindowKeyRouter.resolve(
                phase: .preview,
                state: SearchKeyState(zone: .searchInput, isSearchCaretAtEnd: false),
                stroke: SearchKeyStroke(key: .right)
            )
        )

        // Type menu open routes up/down/enter and consumes unrelated keys.
        XCTAssertEqual(
            SearchWindowKeyRouter.resolve(
                phase: .preview,
                state: SearchKeyState(zone: .typeFilter, isTypeMenuOpen: true),
                stroke: SearchKeyStroke(key: .down)
            ),
            .highlightNextType
        )
        XCTAssertEqual(
            SearchWindowKeyRouter.resolve(
                phase: .preview,
                state: SearchKeyState(zone: .typeFilter, isTypeMenuOpen: true),
                stroke: SearchKeyStroke(key: .enter)
            ),
            .confirmType
        )
        XCTAssertEqual(
            SearchWindowKeyRouter.resolve(
                phase: .preview,
                state: SearchKeyState(zone: .typeFilter, isTypeMenuOpen: true),
                stroke: SearchKeyStroke(key: .other)
            ),
            .consume
        )
    }

    func testTagDragReorderStateSwapsOnCenterCrossAndFinalizes() {
        let t1 = PasteTagViewModel(id: 1, name: "A", color: 0xFF00_00FF, sortOrder: 1)
        let t2 = PasteTagViewModel(id: 2, name: "B", color: 0xFF00_FF00, sortOrder: 2)
        let t3 = PasteTagViewModel(id: 3, name: "C", color: 0xFFFF_0000, sortOrder: 3)
        let persisted = [t1, t2, t3]
        var drag = TagDragReorderState(initial: persisted)

        let frames: [Int64: CGRect] = [
            1: CGRect(x: 0, y: 0, width: 60, height: 28),
            2: CGRect(x: 68, y: 0, width: 60, height: 28),
            3: CGRect(x: 136, y: 0, width: 60, height: 28),
        ]

        drag.startDrag(tagId: 1)
        // Small move does not cross neighbor center (midX = 98): 30 + 50 = 80 < 98.
        drag.handleDragMove(deltaX: 50, framesById: frames)
        XCTAssertEqual(drag.displayList.map(\.id), [1, 2, 3])

        // Crossing center (30 + 75 = 105 > 98) swaps 1 and 2.
        drag.handleDragMove(deltaX: 25, framesById: frames)
        XCTAssertEqual(drag.displayList.map(\.id), [2, 1, 3])

        let finalized = drag.finalizeDrag(persisted: persisted)
        XCTAssertEqual(finalized, [2, 1, 3])
        XCTAssertNil(drag.draggingTagId)

        // Cancelling a subsequent drag reverts to persisted order.
        drag.syncFromSource(persisted)
        drag.startDrag(tagId: 1)
        drag.handleDragMove(deltaX: 80, framesById: frames)
        XCTAssertEqual(drag.displayList.map(\.id), [2, 1, 3])
        drag.cancelDrag(persisted: persisted)
        XCTAssertEqual(drag.displayList.map(\.id), [1, 2, 3])
    }

    @MainActor
    func testTitleEditCommitterSerializesAndHandlesBlankRevertAndFailureRetry() {
        let committer = TitleEditCommitter()
        var reverted = false
        committer.commit(
            text: "   ",
            originalTitle: "Text",
            updateName: { _, _ in XCTFail("blank title must not invoke updateName") },
            onRevert: { reverted = true },
            onSaved: { _ in XCTFail("blank title must not save") },
            onFailure: { XCTFail("blank title must not fail") }
        )
        XCTAssertTrue(reverted)

        // Single in-flight commit ignores duplicate requests; failure unlocks for retry.
        var invocations = 0
        var pendingCompletion: (@MainActor (Bool) -> Void)?
        var failedCount = 0
        var savedValue: String?

        committer.commit(
            text: "Renamed",
            originalTitle: "Text",
            updateName: { _, done in
                invocations += 1
                pendingCompletion = done
            },
            onRevert: {},
            onSaved: { savedValue = $0 },
            onFailure: { failedCount += 1 }
        )
        committer.commit(
            text: "Renamed Again",
            originalTitle: "Text",
            updateName: { _, _ in invocations += 1 },
            onRevert: {},
            onSaved: { savedValue = $0 },
            onFailure: { failedCount += 1 }
        )
        XCTAssertEqual(invocations, 1)

        pendingCompletion?(false)
        XCTAssertEqual(failedCount, 1)
        XCTAssertNil(savedValue)

        // Unlocked after failure -> retry succeeds.
        committer.commit(
            text: "Renamed",
            originalTitle: "Text",
            updateName: { _, done in
                invocations += 1
                done(true)
            },
            onRevert: {},
            onSaved: { savedValue = $0 },
            onFailure: { failedCount += 1 }
        )
        XCTAssertEqual(invocations, 2)
        XCTAssertEqual(savedValue, "Renamed")
    }

    func testIconColorExtractorDeterministicAndEnhancesColor() throws {
        // Render a solid saturated blue 16x16 CGImage and verify deterministic extraction.
        let width = 16
        let height = 16
        var pixels = [UInt8](repeating: 0, count: width * height * 4)
        for i in stride(from: 0, to: pixels.count, by: 4) {
            pixels[i] = 40      // R
            pixels[i + 1] = 100 // G
            pixels[i + 2] = 200 // B
            pixels[i + 3] = 255 // A
        }
        let colorSpace = CGColorSpaceCreateDeviceRGB()
        guard let ctx = CGContext(
            data: &pixels,
            width: width,
            height: height,
            bitsPerComponent: 8,
            bytesPerRow: width * 4,
            space: colorSpace,
            bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue | CGBitmapInfo.byteOrder32Big.rawValue
        ), let cgImage = ctx.makeImage() else {
            XCTFail("failed to construct test CGImage")
            return
        }

        let first = IconColorExtractor.extractDominantColorArgb(from: cgImage)
        let second = IconColorExtractor.extractDominantColorArgb(from: cgImage)
        XCTAssertNotNil(first)
        XCTAssertEqual(first, second)
        if let argb = first {
            let comps = ColorFormatting.components(fromArgb: argb)
            // Blue channel should remain dominant after HSV enhancement.
            XCTAssertGreaterThan(comps.blue, comps.red)
            XCTAssertGreaterThan(comps.blue, comps.green)
        }
    }

    @MainActor
    func testHistoryStoreCutCancelCutUpdateTitleReorderTagsAndSyncToDevice() async throws {
        let host = FakeAppHost()
        host.tagsValue = [
            PasteTagViewModel(id: 1, name: "First", color: 0xFF3B_82F6, sortOrder: 1),
            PasteTagViewModel(id: 2, name: "Second", color: 0xFFEF_4444, sortOrder: 2),
        ]
        host.connectedDevicesValue = [
            ConnectedDeviceViewModel(appInstanceId: "peer-1", displayName: "MacBook Pro"),
        ]

        let store = HistoryStore(pageSize: 10)
        store.activateSubscription(host: host)
        try await Task.sleep(for: .milliseconds(50))

        XCTAssertEqual(store.connectedDevices.map(\.displayName), ["MacBook Pro"])

        store.reorderTags(orderedIds: [2, 1])
        try await Task.sleep(for: .milliseconds(50))
        XCTAssertEqual(host.reorderedTagIds, [[2, 1]])
        XCTAssertEqual(store.tags.map(\.id), [2, 1])

        let savedExpectation = expectation(description: "title updated")
        store.updatePasteTitle(pasteId: 10, title: "My Snippet") { ok in
            XCTAssertTrue(ok)
            savedExpectation.fulfill()
        }
        await fulfillment(of: [savedExpectation], timeout: 2.0)
        XCTAssertEqual(host.updatedTitles.first?.0, 10)
        XCTAssertEqual(host.updatedTitles.first?.1, "My Snippet")

        var notifications: [(String, NotificationMessageType)] = []
        store.onPushNotification = { title, type in
            notifications.append((title, type))
        }

        store.copyPaste(pasteId: 10)
        try await Task.sleep(for: .milliseconds(50))
        XCTAssertNil(store.bannerMessage)
        XCTAssertEqual(notifications.last?.0, store.localeStore.t("copy_successful"))
        XCTAssertEqual(notifications.last?.1, .success)

        store.cutPaste(pasteId: 10)
        try await Task.sleep(for: .milliseconds(50))
        XCTAssertEqual(host.cutPasteIds, [10])
        XCTAssertEqual(store.pendingCutPasteId, 10)
        XCTAssertNil(store.bannerMessage)
        XCTAssertEqual(notifications.count, 2)
        XCTAssertEqual(notifications.last?.0, store.localeStore.t("copy_successful"))
        XCTAssertEqual(notifications.last?.1, .success)

        store.cancelCut()
        try await Task.sleep(for: .milliseconds(50))
        XCTAssertEqual(host.cancelledCutIds, [10])
        XCTAssertNil(store.pendingCutPasteId)
        XCTAssertNil(store.bannerMessage)
        XCTAssertEqual(notifications.count, 2)

        store.syncPasteToDevice(pasteId: 10, device: host.connectedDevicesValue[0])
        try await Task.sleep(for: .milliseconds(50))
        XCTAssertEqual(host.syncedTargets.first?.0, 10)
        XCTAssertEqual(host.syncedTargets.first?.1, "peer-1")
        XCTAssertNil(store.bannerMessage)
        XCTAssertEqual(notifications.last?.0, "Sent to MacBook Pro")
        XCTAssertEqual(notifications.last?.1, .info)
    }

    func testTagDragReorderStateUnequalWidthsDoesNotSkipUnreachedTag() {
        // Reproduces 20pt / 100pt / 20pt chips with 8pt spacing:
        // Chip 1: [0, 20], Chip 2: [28, 128] (midX = 78), Chip 3: [136, 156] (midX = 146).
        let t1 = PasteTagViewModel(id: 1, name: "A", color: 0xFF00_00FF, sortOrder: 1)
        let t2 = PasteTagViewModel(id: 2, name: "LongTagName", color: 0xFF00_FF00, sortOrder: 2)
        let t3 = PasteTagViewModel(id: 3, name: "C", color: 0xFFFF_0000, sortOrder: 3)
        var drag = TagDragReorderState(initial: [t1, t2, t3])

        let initialFrames: [Int64: CGRect] = [
            1: CGRect(x: 0, y: 0, width: 20, height: 28),
            2: CGRect(x: 28, y: 0, width: 100, height: 28),
            3: CGRect(x: 136, y: 0, width: 20, height: 28),
        ]

        drag.startDrag(tagId: 1)
        // Move right by 69pt -> center = 10 + 69 = 79 > 78 -> swaps to [2, 1, 3].
        drag.handleDragMove(deltaX: 69, framesById: initialFrames)
        XCTAssertEqual(drag.displayList.map(\.id), [2, 1, 3])

        // Post-swap layout: Chip 2: [0, 100], Chip 1: [108, 128] (midX = 118), Chip 3: [136, 156] (midX = 146).
        let postSwapFrames: [Int64: CGRect] = [
            2: CGRect(x: 0, y: 0, width: 100, height: 28),
            1: CGRect(x: 108, y: 0, width: 20, height: 28),
            3: CGRect(x: 136, y: 0, width: 20, height: 28),
        ]
        // Pointer center should still be at 79 (118 + (-39) = 79). Moving +1pt gives 80 << 146, must stay [2, 1, 3].
        drag.handleDragMove(deltaX: 1, framesById: postSwapFrames)
        XCTAssertEqual(drag.displayList.map(\.id), [2, 1, 3])
    }

    @MainActor
    func testResetSearchClearsTextKindAndTagFilters() async throws {
        let host = FakeAppHost()
        let store = HistoryStore(pageSize: 10)
        store.activateSubscription(host: host)
        try await Task.sleep(for: .milliseconds(40))

        store.updateSearchText("query")
        store.selectKind(.image)
        store.toggleTagFilter(77)
        try await Task.sleep(for: .milliseconds(40))

        // Simulate filtered snapshot containing only ID 2.
        let filteredGen = store.currentGeneration
        store.applySnapshot(HistorySnapshot(
            revision: 1,
            queryGeneration: filteredGen,
            items: [makeCard(id: 2, preview: "filtered")],
            nextCursor: nil,
            hasMore: false
        ))
        XCTAssertEqual(store.selectedPasteId, 2)

        XCTAssertEqual(store.searchText, "query")
        XCTAssertEqual(store.selectedKind, .image)
        XCTAssertEqual(store.selectedTagId, 77)

        store.resetSearch()
        try await Task.sleep(for: .milliseconds(40))

        XCTAssertEqual(store.searchText, "")
        XCTAssertNil(store.selectedKind)
        XCTAssertNil(store.selectedTagId)
        XCTAssertNil(store.selectedPasteId)
        let lastQuery = host.activeSubscriptionHandle?.queries.last
        XCTAssertEqual(lastQuery?.searchText, "")
        XCTAssertEqual(lastQuery?.kindFilter, [])
        XCTAssertNil(lastQuery?.tagId)

        // When unfiltered snapshot [1, 2] arrives, selection must move to index 0 (ID 1), not keep stale ID 2.
        store.applySnapshot(HistorySnapshot(
            revision: 1,
            queryGeneration: store.currentGeneration,
            items: [makeCard(id: 1, preview: "newest"), makeCard(id: 2, preview: "filtered")],
            nextCursor: nil,
            hasMore: false
        ))
        XCTAssertEqual(store.selectedPasteId, 1)
        XCTAssertEqual(store.selectedCard?.id, 1)
    }

    func testCardDragProviderUsesFullDetailAndAllMultiFileURLs() throws {
        let fullText = String(repeating: "A", count: 400)
        let truncatedCard = makeCard(id: 99, preview: String(repeating: "A", count: 240) + "…")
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
        let urls = CardDragProvider.fileURLs(for: makeCard(id: 100), detail: fileDetail)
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

    @MainActor
    func testSearchWindowDefaultsFocusToPasteListAndSupportsArrowNavigation() {
        let store = HistoryStore()
        XCTAssertEqual(store.focusedZone, .pasteList)

        store.focusZone(.searchInput)
        XCTAssertEqual(store.focusedZone, .searchInput)
        store.resetSearch()
        XCTAssertEqual(store.focusedZone, .pasteList)

        // From pasteList: Left/Right switch cards, Up focuses searchInput.
        XCTAssertEqual(
            SearchWindowKeyRouter.resolve(
                phase: .bubble,
                state: SearchKeyState(zone: .pasteList),
                stroke: SearchKeyStroke(key: .left)
            ),
            .selectPrev
        )
        XCTAssertEqual(
            SearchWindowKeyRouter.resolve(
                phase: .bubble,
                state: SearchKeyState(zone: .pasteList),
                stroke: SearchKeyStroke(key: .right)
            ),
            .selectNext
        )
        XCTAssertEqual(
            SearchWindowKeyRouter.resolve(
                phase: .bubble,
                state: SearchKeyState(zone: .pasteList),
                stroke: SearchKeyStroke(key: .up)
            ),
            .focusSearchInput
        )

        // From searchInput -> typeFilter -> tagBar via Right, and back via Left.
        XCTAssertEqual(
            SearchWindowKeyRouter.resolve(
                phase: .preview,
                state: SearchKeyState(zone: .searchInput, isSearchCaretAtEnd: true),
                stroke: SearchKeyStroke(key: .right)
            ),
            .focusTypeFilter
        )
        XCTAssertEqual(
            SearchWindowKeyRouter.resolve(
                phase: .preview,
                state: SearchKeyState(zone: .typeFilter),
                stroke: SearchKeyStroke(key: .right)
            ),
            .focusTagBar
        )
        XCTAssertEqual(
            SearchWindowKeyRouter.resolve(
                phase: .preview,
                state: SearchKeyState(zone: .typeFilter),
                stroke: SearchKeyStroke(key: .left)
            ),
            .focusSearchInput
        )
        XCTAssertEqual(
            SearchWindowKeyRouter.resolve(
                phase: .preview,
                state: SearchKeyState(zone: .tagBar),
                stroke: SearchKeyStroke(key: .left)
            ),
            .highlightPrevTag
        )
        XCTAssertEqual(
            SearchWindowKeyRouter.resolve(
                phase: .preview,
                state: SearchKeyState(zone: .tagBar),
                stroke: SearchKeyStroke(key: .right)
            ),
            .highlightNextTag
        )
    }

    @MainActor
    func testTypeFilterMenuPresenterAlignsRightEdgeClampsScreenAndRendersOpaque() {
        let searchFrame = CGRect(x: 300, y: 12, width: 600, height: 40)
        let parentFrame = NSRect(x: 0, y: 0, width: 1200, height: 332)
        let screenFrame = NSRect(x: 0, y: 0, width: 1440, height: 900)
        let menuSize = TypeFilterMenuPresenter.menuSize()

        let frame = TypeFilterMenuPresenter.panelFrame(
            searchFieldFrame: searchFrame,
            parentPanelFrame: parentFrame,
            screenFrame: screenFrame,
            menuSize: menuSize
        )
        XCTAssertEqual(frame.maxX, parentFrame.minX + searchFrame.maxX, accuracy: 0.01)
        XCTAssertEqual(frame.maxY, parentFrame.maxY - (searchFrame.maxY + 4), accuracy: 0.01)
        XCTAssertEqual(frame.size.width, menuSize.width, accuracy: 0.01)
        XCTAssertEqual(frame.size.height, menuSize.height, accuracy: 0.01)

        // When the search window is at minimum height (250pt), the menu flips above the search
        // field instead of overlapping the search field or its type-filter trigger button.
        let shortParent = NSRect(x: 0, y: 0, width: 1200, height: 250)
        let flipped = TypeFilterMenuPresenter.panelFrame(
            searchFieldFrame: searchFrame,
            parentPanelFrame: shortParent,
            screenFrame: screenFrame,
            menuSize: menuSize
        )
        let searchFieldScreenRect = NSRect(
            x: shortParent.minX + searchFrame.minX,
            y: shortParent.maxY - searchFrame.maxY,
            width: searchFrame.width,
            height: searchFrame.height
        )
        XCTAssertFalse(flipped.intersects(searchFieldScreenRect), "Flipped menu must not overlap search field/trigger")
        XCTAssertEqual(flipped.minY, searchFieldScreenRect.maxY + 4, accuracy: 0.01)
        XCTAssertEqual(flipped.maxX, shortParent.minX + searchFrame.maxX, accuracy: 0.01)

        // Verify the rendered menu surface is opaque (no Liquid Glass bleed-through).
        _ = NSApplication.shared
        let store = HistoryStore()
        store.selectKind(nil)
        let view = TypeFilterMenuContentView(store: store, onSelect: { _ in })
        let window = NSWindow(
            contentRect: NSRect(origin: NSPoint(x: -2000, y: -2000), size: menuSize),
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        window.isOpaque = false
        window.backgroundColor = .clear
        let hosting = NSHostingView(rootView: view)
        hosting.frame = NSRect(origin: .zero, size: menuSize)
        window.contentView = hosting
        window.layoutIfNeeded()
        hosting.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.05))

        guard let rep = hosting.bitmapImageRepForCachingDisplay(in: hosting.bounds) else {
            XCTFail("Failed to allocate bitmap image rep")
            return
        }
        hosting.cacheDisplay(in: hosting.bounds, to: rep)
        let interiorAlpha: CGFloat = rep.colorAt(x: rep.pixelsWide / 2, y: rep.pixelsHigh / 2)?.alphaComponent ?? 0
        XCTAssertGreaterThan(interiorAlpha, 0.98, "Type filter menu background must be opaque")
    }

    @MainActor
    func testTypeFilterMenuKeyboardNavigationStartsFromSelectedKind() {
        _ = NSApplication.shared
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 1200, height: 332),
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        window.orderFrontRegardless()
        defer { window.orderOut(nil) }

        let store = HistoryStore()
        store.selectKind(.image)
        let imageIndex = SearchWindowMetrics.filterTypeChoices.firstIndex(of: .image)!

        let presenter = TypeFilterMenuPresenter()
        store.openTypeMenu()
        presenter.present(
            store: store,
            searchFieldFrame: CGRect(x: 300, y: 12, width: 600, height: 40),
            in: window,
            onSelect: { store.selectKind($0) },
            onDismiss: { store.closeTypeMenu() }
        )
        defer { presenter.dismiss(notify: false) }

        XCTAssertTrue(presenter.isPresented)
        XCTAssertEqual(store.highlightedTypeIndex, imageIndex)

        // Starting from .image (index 5), moving Down + confirming must select .file (index 6).
        store.moveHighlightedType(delta: 1)
        XCTAssertEqual(store.highlightedTypeIndex, imageIndex + 1)
        store.confirmHighlightedType()
        presenter.dismiss(notify: false)

        XCTAssertEqual(store.selectedKind, .file)
        XCTAssertFalse(store.isTypeMenuOpen)
        XCTAssertFalse(presenter.isPresented)
    }

    @MainActor
    func testTypeFilterMenuBlocksDeleteShortcutAndDismissesOnTab() async throws {
        let host = FakeAppHost()
        let lifecycle = AppLifecycleController { host }
        let startExp = expectation(description: "lifecycle started")
        lifecycle.start { _ in startExp.fulfill() }
        await fulfillment(of: [startExp], timeout: 2.0)

        let store = HistoryStore()
        let controller = FloatingPanelController(
            store: store,
            lifecycle: lifecycle,
            permissionChecker: FakePermissionChecker(trusted: true)
        )
        controller.showPanel()
        defer { controller.hidePanel(restoreFocus: false) }
        try await Task.sleep(for: .milliseconds(40))

        store.applySnapshot(HistorySnapshot(
            revision: 1,
            queryGeneration: store.currentGeneration,
            items: [makeCard(id: 42, preview: "keep me")],
            nextCursor: nil,
            hasMore: false
        ))
        XCTAssertEqual(store.selectedPasteId, 42)

        // Focus typeFilter and open menu via Enter.
        store.focusZone(.typeFilter)
        guard let panelWindow = NSApp.windows.first(where: { $0 is CrossPastePanel }) else {
            XCTFail("Expected CrossPastePanel")
            return
        }
        panelWindow.makeKey()
        try await Task.sleep(for: .milliseconds(30))

        func sendKey(keyCode: UInt16, modifiers: NSEvent.ModifierFlags = [], chars: String = "") {
            guard let event = NSEvent.keyEvent(
                with: .keyDown,
                location: .zero,
                modifierFlags: modifiers,
                timestamp: ProcessInfo.processInfo.systemUptime,
                windowNumber: panelWindow.windowNumber,
                context: nil,
                characters: chars,
                charactersIgnoringModifiers: chars,
                isARepeat: false,
                keyCode: keyCode
            ) else { return }
            NSApp.sendEvent(event)
        }

        // Open type menu with Return.
        sendKey(keyCode: 36, chars: "\r")
        XCTAssertTrue(store.isTypeMenuOpen)
        XCTAssertTrue(controller.isTypeFilterMenuPresented)

        // Pressing Cmd+Backspace while type menu is open must NOT delete the card behind it.
        sendKey(keyCode: 51, modifiers: [.command], chars: "\u{7f}")
        try await Task.sleep(for: .milliseconds(40))
        XCTAssertTrue(host.deletedPasteIds.isEmpty, "Cmd+Backspace must not delete card while type menu is open")
        XCTAssertTrue(store.isTypeMenuOpen)
        XCTAssertTrue(controller.isTypeFilterMenuPresented)

        // Pressing Tab while type menu is open must dismiss the floating menu panel and move focus to tagBar.
        sendKey(keyCode: 48, chars: "\t")
        XCTAssertFalse(store.isTypeMenuOpen)
        XCTAssertFalse(controller.isTypeFilterMenuPresented, "Tab must dismiss the type menu child panel")
        XCTAssertEqual(store.focusedZone, .tagBar)
    }

    @MainActor
    func testOpenTypeFilterMenuUpdatesAppearanceOnThemeModeAndSystemNotification() async throws {
        let host = FakeAppHost()
        let lifecycle = AppLifecycleController { host }
        let startExp = expectation(description: "lifecycle started")
        lifecycle.start { _ in startExp.fulfill() }
        await fulfillment(of: [startExp], timeout: 2.0)

        let previousAppAppearance = NSApp.appearance
        defer { NSApp.appearance = previousAppAppearance }

        let store = HistoryStore()
        let controller = FloatingPanelController(
            store: store,
            lifecycle: lifecycle,
            permissionChecker: FakePermissionChecker(trusted: true)
        )
        controller.updateThemeMode(.light)
        controller.showPanel()
        defer { controller.hidePanel(restoreFocus: false) }
        try await Task.sleep(for: .milliseconds(40))

        store.focusZone(.typeFilter)
        guard let panelWindow = NSApp.windows.first(where: { $0 is CrossPastePanel && $0.isVisible }) else {
            XCTFail("Expected visible CrossPastePanel")
            return
        }
        panelWindow.makeKey()
        try await Task.sleep(for: .milliseconds(30))

        guard let openEvent = NSEvent.keyEvent(
            with: .keyDown,
            location: .zero,
            modifierFlags: [],
            timestamp: ProcessInfo.processInfo.systemUptime,
            windowNumber: panelWindow.windowNumber,
            context: nil,
            characters: "\r",
            charactersIgnoringModifiers: "\r",
            isARepeat: false,
            keyCode: 36
        ) else {
            XCTFail("Failed to construct Return key event")
            return
        }
        NSApp.sendEvent(openEvent)
        XCTAssertTrue(controller.isTypeFilterMenuPresented)
        XCTAssertEqual(controller.panelAppearanceName, .vibrantLight)
        XCTAssertEqual(controller.typeFilterMenuAppearanceName, .aqua)

        // Switching explicit ThemeMode updates both the parent panel and open menu panel.
        controller.updateThemeMode(.dark)
        XCTAssertEqual(controller.panelAppearanceName, .vibrantDark)
        XCTAssertEqual(controller.typeFilterMenuAppearanceName, .darkAqua)

        // Under `.system`, a macOS appearance change notification updates both panels together.
        NSApp.appearance = NSAppearance(named: .aqua)
        controller.updateThemeMode(.system)
        XCTAssertEqual(controller.panelAppearanceName, .vibrantLight)
        XCTAssertEqual(controller.typeFilterMenuAppearanceName, .aqua)

        NSApp.appearance = NSAppearance(named: .darkAqua)
        DistributedNotificationCenter.default().post(
            name: Notification.Name("AppleInterfaceThemeChangedNotification"),
            object: nil
        )
        try await Task.sleep(for: .milliseconds(80))
        XCTAssertEqual(controller.panelAppearanceName, .vibrantDark)
        XCTAssertEqual(controller.typeFilterMenuAppearanceName, .darkAqua)
    }

    @MainActor
    func testFloatingPanelControllerShowPanelKeepsInitialFocusOnPasteList() throws {
        let host = FakeAppHost()
        let lifecycle = AppLifecycleController { host }
        let startExp = expectation(description: "lifecycle started")
        lifecycle.start { _ in startExp.fulfill() }
        wait(for: [startExp], timeout: 2.0)

        let store = HistoryStore()
        let controller = FloatingPanelController(
            store: store,
            lifecycle: lifecycle,
            permissionChecker: FakePermissionChecker(trusted: true)
        )
        controller.showPanel()
        defer { controller.hidePanel(restoreFocus: false) }
        RunLoop.main.run(until: Date().addingTimeInterval(0.05))

        XCTAssertEqual(store.focusedZone, .pasteList)
    }

    func testHorizontalScrollbarMetricsCalculatesThumbWidthOffsetAndReverseMapping() {
        let nonScrollable = HorizontalScrollbarMetrics(
            contentOffsetX: 0,
            viewportWidth: 1000,
            contentWidth: 900,
            trackWidth: 992
        )
        XCTAssertFalse(nonScrollable.isScrollable)
        XCTAssertEqual(nonScrollable.thumbWidth, 0)
        XCTAssertEqual(nonScrollable.thumbOffsetX, 0)

        let atStart = HorizontalScrollbarMetrics(
            contentOffsetX: 0,
            viewportWidth: 500,
            contentWidth: 2000,
            trackWidth: 1000
        )
        XCTAssertTrue(atStart.isScrollable)
        XCTAssertEqual(atStart.maxScrollOffset, 1500, accuracy: 0.01)
        XCTAssertEqual(atStart.thumbWidth, 250, accuracy: 0.01)
        XCTAssertEqual(atStart.thumbOffsetX, 0, accuracy: 0.01)

        let atMid = HorizontalScrollbarMetrics(
            contentOffsetX: 750,
            viewportWidth: 500,
            contentWidth: 2000,
            trackWidth: 1000
        )
        XCTAssertEqual(atMid.thumbOffsetX, 375, accuracy: 0.01)

        let atEnd = HorizontalScrollbarMetrics(
            contentOffsetX: 1500,
            viewportWidth: 500,
            contentWidth: 2000,
            trackWidth: 1000
        )
        XCTAssertEqual(atEnd.thumbOffsetX, 750, accuracy: 0.01)

        // Very long content clamps thumb to minThumbWidth (16pt).
        let clampedThumb = HorizontalScrollbarMetrics(
            contentOffsetX: 0,
            viewportWidth: 100,
            contentWidth: 100_000,
            trackWidth: 1000
        )
        XCTAssertEqual(clampedThumb.thumbWidth, HorizontalScrollbarMetrics.minThumbWidth, accuracy: 0.01)

        // Reverse mapping from thumb position back to content offset.
        XCTAssertEqual(
            HorizontalScrollbarMetrics.contentOffsetX(
                forThumbOffsetX: 375,
                thumbWidth: 250,
                trackWidth: 1000,
                maxScrollOffset: 1500
            ),
            750,
            accuracy: 0.01
        )
        XCTAssertEqual(
            HorizontalScrollbarMetrics.contentOffsetX(
                forThumbOffsetX: -50,
                thumbWidth: 250,
                trackWidth: 1000,
                maxScrollOffset: 1500
            ),
            0,
            accuracy: 0.01
        )
        XCTAssertEqual(
            HorizontalScrollbarMetrics.contentOffsetX(
                forThumbOffsetX: 9999,
                thumbWidth: 250,
                trackWidth: 1000,
                maxScrollOffset: 1500
            ),
            1500,
            accuracy: 0.01
        )
    }

    @MainActor
    func testHorizontalScrollControllerStaysHiddenAtRestRevealsOnScrollAndAutoHides() async throws {
        let controller = HorizontalScrollController(hideDelayNanoseconds: 60_000_000)

        // Initial layout metrics must not flash the scrollbar when resting at x = 0.
        controller.updateMetrics(contentOffsetX: 0, viewportWidth: 1000, contentWidth: 3000)
        XCTAssertTrue(controller.isScrollable)
        XCTAssertFalse(controller.isScrollbarVisible)

        // Scrolling reveals the scrollbar and schedules auto-hide.
        controller.updateMetrics(contentOffsetX: 120, viewportWidth: 1000, contentWidth: 3000)
        XCTAssertTrue(controller.isScrollbarVisible)

        try await Task.sleep(for: .milliseconds(120))
        XCTAssertFalse(controller.isScrollbarVisible)

        // Hover keeps it visible until pointer leaves, then auto-hides.
        controller.setHovered(true)
        XCTAssertTrue(controller.isScrollbarVisible)
        try await Task.sleep(for: .milliseconds(100))
        XCTAssertTrue(controller.isScrollbarVisible)

        controller.setHovered(false)
        try await Task.sleep(for: .milliseconds(120))
        XCTAssertFalse(controller.isScrollbarVisible)

        // Non-scrollable content always hides the scrollbar immediately.
        controller.setHovered(true)
        XCTAssertTrue(controller.isScrollbarVisible)
        controller.updateMetrics(contentOffsetX: 0, viewportWidth: 1000, contentWidth: 800)
        XCTAssertFalse(controller.isScrollable)
        XCTAssertFalse(controller.isScrollbarVisible)
    }

    @MainActor
    func testHorizontalScrollControllerFilterRecoveryReattachAndAccessibilitySteps() async throws {
        func makeScrollView(viewportWidth: CGFloat, contentWidth: CGFloat) -> NSScrollView {
            let sv = NSScrollView(frame: NSRect(x: 0, y: 0, width: viewportWidth, height: 268))
            let doc = NSView(frame: NSRect(x: 0, y: 0, width: contentWidth, height: 268))
            sv.documentView = doc
            sv.layoutSubtreeIfNeeded()
            return sv
        }

        let controller = HorizontalScrollController(hideDelayNanoseconds: 60_000_000)
        let firstSV = makeScrollView(viewportWidth: 500, contentWidth: 2000)
        controller.attach(scrollView: firstSV)
        XCTAssertFalse(controller.isScrollbarVisible)

        // Scroll away from start -> reveals scrollbar.
        controller.scrollTo(offsetX: 900)
        XCTAssertEqual(controller.contentOffsetX, 900, accuracy: 0.5)
        XCTAssertTrue(controller.isScrollbarVisible)

        // Simulate filter yielding empty results (unmounting scroll view) and clearing filter
        // (attaching a fresh NSScrollView starting at x = 0): scrollbar must stay hidden.
        controller.resetVisibility()
        let secondSV = makeScrollView(viewportWidth: 500, contentWidth: 2000)
        controller.attach(scrollView: secondSV)
        XCTAssertEqual(controller.contentOffsetX, 0, accuracy: 0.5)
        XCTAssertFalse(controller.isScrollbarVisible)

        // Accessibility increment/decrement steps scroll the attached NSScrollView.
        controller.scrollByAccessibilityStep(increment: true)
        XCTAssertEqual(controller.contentOffsetX, 400, accuracy: 0.5)
        XCTAssertEqual(secondSV.contentView.bounds.origin.x, 400, accuracy: 0.5)
        XCTAssertTrue(controller.isScrollbarVisible)

        controller.scrollByAccessibilityStep(increment: false)
        XCTAssertEqual(controller.contentOffsetX, 0, accuracy: 0.5)
        XCTAssertEqual(secondSV.contentView.bounds.origin.x, 0, accuracy: 0.5)

        // Verify observer defers initial metric publishing off the synchronous attach/update turn.
        let deferredController = HorizontalScrollController(hideDelayNanoseconds: 60_000_000)
        let thirdSV = makeScrollView(viewportWidth: 600, contentWidth: 2400)
        let observerView = HorizontalScrollObserver.ObserverNSView()
        let coordinator = HorizontalScrollObserver.Coordinator(controller: deferredController)
        observerView.onAttach = { [weak coordinator] view in
            coordinator?.attachIfNeeded(from: view)
        }
        thirdSV.documentView?.addSubview(observerView)
        // Must still be 0 synchronously right after addSubview/attachIfNeeded.
        XCTAssertEqual(deferredController.viewportWidth, 0)
        XCTAssertEqual(deferredController.contentWidth, 0)

        try await Task.sleep(for: .milliseconds(30))
        XCTAssertEqual(deferredController.viewportWidth, 600, accuracy: 0.5)
        XCTAssertEqual(deferredController.contentWidth, 2400, accuracy: 0.5)
        XCTAssertFalse(deferredController.isScrollbarVisible)
    }

    @MainActor
    func testPasteCardRowViewRendersRoundedCornersAndSquareBounds() throws {
        _ = NSApplication.shared
        let metrics = SearchWindowMetrics(searchWindowHeight: SearchWindowMetrics.defaultHeight)
        XCTAssertEqual(metrics.cardSize, 252)

        var card = makeCard(id: 1, preview: "#FF0000")
        card.kind = .color
        card.colorArgb = Int32(bitPattern: 0xFFFF_0000)
        card.title = "Color"

        let view = PasteCardRowView(
            card: card,
            index: 0,
            metrics: metrics,
            isSelected: false,
            showTop9: false,
            relativeTime: "1m ago",
            tags: [],
            onSelect: {},
            onDoubleTap: {},
            onCopy: {},
            onPaste: { _ in },
            onOpenDetail: {},
            onToggleTag: { _ in },
            onDelete: {}
        )

        let size = NSSize(width: metrics.cardSize, height: metrics.cardSize)
        let window = NSWindow(
            contentRect: NSRect(origin: NSPoint(x: -2000, y: -2000), size: size),
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        window.isOpaque = false
        window.backgroundColor = .clear

        let hosting = NSHostingView(rootView: view)
        hosting.frame = NSRect(origin: .zero, size: size)
        window.contentView = hosting
        window.layoutIfNeeded()
        hosting.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.05))

        XCTAssertEqual(hosting.fittingSize.width, metrics.cardSize, accuracy: 0.5)
        XCTAssertEqual(hosting.fittingSize.height, metrics.cardSize, accuracy: 0.5)

        guard let rep = hosting.bitmapImageRepForCachingDisplay(in: hosting.bounds) else {
            XCTFail("Failed to allocate bitmap image rep")
            return
        }
        hosting.cacheDisplay(in: hosting.bounds, to: rep)

        let maxX = rep.pixelsWide - 1
        let maxY = rep.pixelsHigh - 1
        // All four outer corner pixels must be transparent (clipped by the 10pt corner radius),
        // while the interior remains opaque.
        let topLeftAlpha: CGFloat = rep.colorAt(x: 0, y: 0)?.alphaComponent ?? 1.0
        let topRightAlpha: CGFloat = rep.colorAt(x: maxX, y: 0)?.alphaComponent ?? 1.0
        let bottomLeftAlpha: CGFloat = rep.colorAt(x: 0, y: maxY)?.alphaComponent ?? 1.0
        let bottomRightAlpha: CGFloat = rep.colorAt(x: maxX, y: maxY)?.alphaComponent ?? 1.0
        let cornerAlphas: [CGFloat] = [topLeftAlpha, topRightAlpha, bottomLeftAlpha, bottomRightAlpha]
        for (idx, alpha) in cornerAlphas.enumerated() {
            XCTAssertLessThan(alpha, 0.25, "Corner \(idx) should be clipped transparent, got alpha \(alpha)")
        }

        let centerAlpha: CGFloat = rep.colorAt(x: rep.pixelsWide / 2, y: rep.pixelsHigh / 2)?.alphaComponent ?? 0.0
        XCTAssertGreaterThan(centerAlpha, 0.9)
    }

    @MainActor
    func testPasteCardRowViewScalesTitleAndTimeInkHeightWithSearchWindowHeight() throws {
        _ = NSApplication.shared

        func measureHeaderTextInkSpanPt(searchWindowHeight: CGFloat) -> CGFloat? {
            let metrics = SearchWindowMetrics(searchWindowHeight: searchWindowHeight)
            var card = makeCard(id: 99, preview: "#112233")
            card.kind = .color
            card.colorArgb = Int32(bitPattern: 0xFF11_2233)
            card.title = "MMMM"

            let view = PasteCardRowView(
                card: card,
                index: 0,
                metrics: metrics,
                isSelected: false,
                showTop9: false,
                relativeTime: "88m ago",
                tags: [],
                onSelect: {},
                onDoubleTap: {},
                onCopy: {},
                onPaste: { _ in },
                onOpenDetail: {},
                onToggleTag: { _ in },
                onDelete: {}
            )

            let size = NSSize(width: metrics.cardSize, height: metrics.cardSize)
            let window = NSWindow(
                contentRect: NSRect(origin: NSPoint(x: -2000, y: -2000), size: size),
                styleMask: [.borderless],
                backing: .buffered,
                defer: false
            )
            window.appearance = NSAppearance(named: .aqua)
            window.isOpaque = false
            window.backgroundColor = .clear

            let hosting = NSHostingView(rootView: view)
            hosting.frame = NSRect(origin: .zero, size: size)
            window.contentView = hosting
            window.layoutIfNeeded()
            hosting.layoutSubtreeIfNeeded()
            RunLoop.main.run(until: Date().addingTimeInterval(0.05))

            guard let rep = hosting.bitmapImageRepForCachingDisplay(in: hosting.bounds) else {
                return nil
            }
            hosting.cacheDisplay(in: hosting.bounds, to: rep)

            let scaleX = CGFloat(rep.pixelsWide) / size.width
            let scaleY = CGFloat(rep.pixelsHigh) / size.height
            let headerMaxPy = min(rep.pixelsHigh - 1, Int((metrics.cardTitleHeight * scaleY).rounded(.down)))
            let bgX = Int((12.0 * scaleX).rounded())
            let bgY = max(2, Int((4.0 * scaleY).rounded()))
            guard let bg = rep.colorAt(x: bgX, y: bgY)?.usingColorSpace(.sRGB) else {
                return nil
            }

            let minScanX = Int((16.0 * scaleX).rounded())
            let maxScanX = min(rep.pixelsWide - 1, Int((metrics.cardSize * 0.50 * scaleX).rounded()))
            var minInkY = Int.max
            var maxInkY = Int.min
            for y in 2..<headerMaxPy {
                for x in minScanX..<maxScanX {
                    guard let c = rep.colorAt(x: x, y: y)?.usingColorSpace(.sRGB) else { continue }
                    let diff = abs(c.redComponent - bg.redComponent)
                        + abs(c.greenComponent - bg.greenComponent)
                        + abs(c.blueComponent - bg.blueComponent)
                    if diff > 0.25 {
                        minInkY = min(minInkY, y)
                        maxInkY = max(maxInkY, y)
                    }
                }
            }
            guard maxInkY > minInkY else { return nil }
            return CGFloat(maxInkY - minInkY + 1) / scaleY
        }

        let defaultSpan = try XCTUnwrap(measureHeaderTextInkSpanPt(searchWindowHeight: SearchWindowMetrics.defaultHeight))
        let tallSpan = try XCTUnwrap(measureHeaderTextInkSpanPt(searchWindowHeight: SearchWindowMetrics.maxHeight))
        XCTAssertGreaterThan(
            tallSpan,
            defaultSpan * 1.25,
            "Tall search window (\(tallSpan)pt) should render title+time ink proportionally larger than default (\(defaultSpan)pt)"
        )
    }

    // MARK: - SourceIconCropper (Kotlin AppSourceIconAlphaTrim / Crop / Trim parity)

    func testSourceIconCropperRequestSizesMatchKotlinFormulas() {
        // Kotlin AppSourceIconCropTransformation.requestSize(sizePx):
        // trimFactor = 1f - 2f * 0.075f = 0.85f
        // cropFactor = 1f - 0.12f - 0.12f = 0.76f
        // (sizePx / (0.85f * 0.76f)).roundToInt()
        XCTAssertEqual(SourceIconCropper.sideCardRequestSize(sizePx: 60), 93)
        XCTAssertEqual(SourceIconCropper.sideCardRequestSize(sizePx: 120), 186)

        // Kotlin AppSourceIconTrimTransformation.requestSize(sizePx):
        // (sizePx * 2f / 0.85f).roundToInt()
        XCTAssertEqual(SourceIconCropper.trimRequestSize(sizePx: 28), 66)
        XCTAssertEqual(SourceIconCropper.trimRequestSize(sizePx: 56), 132)
    }

    func testDetectSymmetricTrimMatchesKotlinThresholdsAndMargins() {
        // 200x200 image with 20px transparent border around an opaque center.
        // marginPx = round(200 * 0.025) = 5, minTrimPx = max(round(200 * 0.02), 1) = 4
        // appliedTrim = 20 - 5 = 15 >= 4 -> 15
        let w = 200
        let h = 200
        var pixels = [UInt8](repeating: 0, count: w * h * 4)
        for y in 20..<(h - 20) {
            for x in 20..<(w - 20) {
                let offset = (y * w + x) * 4
                pixels[offset] = 255
                pixels[offset + 3] = 255
            }
        }
        // Alpha <= 4 in outer border should still be treated as transparent.
        pixels[(5 * w + 5) * 4 + 3] = 4
        XCTAssertEqual(SourceIconCropper.detectSymmetricTrim(rgbaPixels: pixels, width: w, height: h), 15)

        // Alpha == 5 at (10, 10) reduces minPadding to 10 -> appliedTrim = 10 - 5 = 5 >= 4 -> 5.
        pixels[(10 * w + 10) * 4 + 3] = 5
        XCTAssertEqual(SourceIconCropper.detectSymmetricTrim(rgbaPixels: pixels, width: w, height: h), 5)

        // Alpha == 5 at (8, 8) reduces minPadding to 8 -> appliedTrim = 8 - 5 = 3 < minTrimPx(4) -> 0.
        pixels[(8 * w + 8) * 4 + 3] = 5
        XCTAssertEqual(SourceIconCropper.detectSymmetricTrim(rgbaPixels: pixels, width: w, height: h), 0)

        // Fully transparent image returns 0.
        let empty = [UInt8](repeating: 0, count: w * h * 4)
        XCTAssertEqual(SourceIconCropper.detectSymmetricTrim(rgbaPixels: empty, width: w, height: h), 0)
    }

    func testCropForSideCardAndAlphaTrimOnCGImageVerifyOrientationAndBounds() throws {
        // 100x100 RGBA image with 10px transparent padding on all sides (content in [10..89]).
        // Top half of content (y in 10..49) is red; bottom half (y in 50..89) is blue.
        // Leftmost content column (x == 10) is green so we verify CROP_LEFT = 0 preserves it.
        // Rightmost content columns (x in 80..89) are yellow so we verify CROP_RIGHT = 0.12 removes them.
        let width = 100
        let height = 100
        var rgba = [UInt8](repeating: 0, count: width * height * 4)
        for y in 10..<90 {
            for x in 10..<90 {
                let offset = (y * width + x) * 4
                if x == 10 {
                    rgba[offset] = 0; rgba[offset + 1] = 255; rgba[offset + 2] = 0; rgba[offset + 3] = 255
                } else if x >= 80 {
                    rgba[offset] = 255; rgba[offset + 1] = 255; rgba[offset + 2] = 0; rgba[offset + 3] = 255
                } else if y < 50 {
                    rgba[offset] = 255; rgba[offset + 1] = 0; rgba[offset + 2] = 0; rgba[offset + 3] = 255
                } else {
                    rgba[offset] = 0; rgba[offset + 1] = 0; rgba[offset + 2] = 255; rgba[offset + 3] = 255
                }
            }
        }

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

        // Expected trim: marginPx = round(100 * 0.025) = 3, minTrimPx = 2 -> trim = 10 - 3 = 7.
        // Trimmed size: 100 - 14 = 86x86 (origin at (7, 7)).
        let trimmed = SourceIconCropper.trimTransparentPadding(cgImage)
        XCTAssertEqual(trimmed.width, 86)
        XCTAssertEqual(trimmed.height, 86)

        // Expected sideCardCrop:
        // left = 7 + round(86 * 0.0) = 7
        // top = 7 + round(86 * 0.12) = 7 + 10 = 17
        // right = 7 + 86 - round(86 * 0.12) = 93 - 10 = 83
        // bottom = 7 + 86 - round(86 * 0.12) = 93 - 10 = 83
        // outWidth = 76, outHeight = 66
        let cropped = SourceIconCropper.cropForSideCard(cgImage)
        XCTAssertEqual(cropped.width, 76)
        XCTAssertEqual(cropped.height, 66)

        // Read cropped pixels back to verify orientation and kept/removed regions.
        var outPixels = [UInt8](repeating: 0, count: cropped.width * cropped.height * 4)
        outPixels.withUnsafeMutableBytes { buf in
            if let ctx = CGContext(
                data: buf.baseAddress,
                width: cropped.width,
                height: cropped.height,
                bitsPerComponent: 8,
                bytesPerRow: cropped.width * 4,
                space: colorSpace,
                bitmapInfo: bitmapInfo
            ) {
                ctx.interpolationQuality = .none
                ctx.draw(cropped, in: CGRect(x: 0, y: 0, width: cropped.width, height: cropped.height))
            }
        }
        func pixel(x: Int, y: Int) -> (UInt8, UInt8, UInt8, UInt8) {
            let o = (y * cropped.width + x) * 4
            return (outPixels[o], outPixels[o + 1], outPixels[o + 2], outPixels[o + 3])
        }

        // Original x == 10 maps to cropped x = 10 - 7 = 3 (preserved green left edge, with 3px safety margin on left).
        XCTAssertEqual(pixel(x: 0, y: 10).3, 0, "Left safety margin (3px) should remain transparent")
        let leftEdge = pixel(x: 3, y: 10)
        XCTAssertEqual(leftEdge.0, 0)
        XCTAssertEqual(leftEdge.1, 255)
        XCTAssertEqual(leftEdge.2, 0)

        // Top row of cropped (original y == 17) is in the red top half.
        let topSample = pixel(x: 10, y: 0)
        XCTAssertEqual(topSample.0, 255)
        XCTAssertEqual(topSample.2, 0)

        // Bottom row of cropped (original y == 82) is in the blue bottom half.
        let bottomSample = pixel(x: 10, y: cropped.height - 1)
        XCTAssertEqual(bottomSample.0, 0)
        XCTAssertEqual(bottomSample.2, 255)

        // Rightmost column of cropped (original x == 82) is inside the yellow band (80..89),
        // while the outer right padding and outer yellow columns (83..89) were cropped off.
        let rightEdge = pixel(x: cropped.width - 1, y: 10)
        XCTAssertEqual(rightEdge.0, 255)
        XCTAssertEqual(rightEdge.1, 255)
        XCTAssertEqual(rightEdge.2, 0)
        XCTAssertEqual(rightEdge.3, 255)
    }

    func testImageCacheSeparatesTransformedVariantsForSamePath() throws {
        // Write a 100x100 PNG with 10px transparent padding to a temp file.
        let width = 100
        let height = 100
        var rgba = [UInt8](repeating: 0, count: width * height * 4)
        for y in 10..<90 {
            for x in 10..<90 {
                let offset = (y * width + x) * 4
                rgba[offset] = 40; rgba[offset + 1] = 120; rgba[offset + 2] = 240; rgba[offset + 3] = 255
            }
        }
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
        let rep = NSBitmapImageRep(cgImage: cgImage)
        let pngData = try XCTUnwrap(rep.representation(using: .png, properties: [:]))
        let url = FileManager.default.temporaryDirectory
            .appendingPathComponent("crosspaste-icon-crop-\(UUID().uuidString).png")
        try pngData.write(to: url)
        defer { try? FileManager.default.removeItem(at: url) }

        let cache = ImageCache()
        let rawExp = expectation(description: "load raw")
        let trimExp = expectation(description: "load alphaTrim")
        let cropExp = expectation(description: "load sideCardCrop")
        var rawImg: NSImage?
        var trimImg: NSImage?
        var cropImg: NSImage?

        cache.loadImage(path: url.path, maxPixelSize: 100, transform: .none) { img in
            rawImg = img
            rawExp.fulfill()
        }
        cache.loadImage(path: url.path, maxPixelSize: 100, transform: .alphaTrim) { img in
            trimImg = img
            trimExp.fulfill()
        }
        cache.loadImage(path: url.path, maxPixelSize: 100, transform: .sideCardCrop) { img in
            cropImg = img
            cropExp.fulfill()
        }
        wait(for: [rawExp, trimExp, cropExp], timeout: 3.0)

        XCTAssertEqual(rawImg?.size, NSSize(width: 100, height: 100))
        XCTAssertEqual(trimImg?.size, NSSize(width: 86, height: 86))
        XCTAssertEqual(cropImg?.size, NSSize(width: 76, height: 66))
        XCTAssertEqual(cache.cachedImage(forPath: url.path, maxPixelSize: 100, transform: .none)?.size, NSSize(width: 100, height: 100))
        XCTAssertEqual(cache.cachedImage(forPath: url.path, maxPixelSize: 100, transform: .alphaTrim)?.size, NSSize(width: 86, height: 86))
        XCTAssertEqual(cache.cachedImage(forPath: url.path, maxPixelSize: 100, transform: .sideCardCrop)?.size, NSSize(width: 76, height: 66))
    }

    func testDefaultTypeIconColorsMatchUnifiedTonalPalette() {
        let lightText = SearchWindowMetrics.defaultTypeIconColors(for: .text, isDark: false)
        XCTAssertEqual(UInt32(bitPattern: lightText.foregroundArgb), 0xFF1D_4ED8)
        XCTAssertEqual(UInt32(bitPattern: lightText.backgroundArgb), 0xFFEA_F2FF)

        let darkImage = SearchWindowMetrics.defaultTypeIconColors(for: .image, isDark: true)
        XCTAssertEqual(UInt32(bitPattern: darkImage.foregroundArgb), 0xFFFB_7185)
        XCTAssertEqual(UInt32(bitPattern: darkImage.backgroundArgb), 0xFF5C_1E30)

        let darkColor = SearchWindowMetrics.defaultTypeIconColors(for: .color, isDark: true)
        XCTAssertEqual(UInt32(bitPattern: darkColor.foregroundArgb), 0xFFF0_ABFC)
        XCTAssertEqual(UInt32(bitPattern: darkColor.backgroundArgb), 0xFF59_1C64)

        let darkRtf = SearchWindowMetrics.defaultTypeIconColors(for: .rtf, isDark: true)
        XCTAssertEqual(UInt32(bitPattern: darkRtf.foregroundArgb), 0xFF22_D3EE)
        XCTAssertEqual(UInt32(bitPattern: darkRtf.backgroundArgb), 0xFF16_4E63)
    }

    @MainActor
    func testPasteCardRowViewRendersCroppedSourceIconFlushTopRightFullTitleHeight() throws {
        // Create a 120x120 two-tone icon (top half bright red, bottom half bright blue) with 12px
        // transparent padding. Using two distinct vertical halves proves the rendered pixels at the
        // right edge and bottom edge of the header come from the cropped icon itself rather than
        // any solid header background color.
        let width = 120
        let height = 120
        var rgba = [UInt8](repeating: 0, count: width * height * 4)
        for y in 12..<108 {
            for x in 12..<108 {
                let o = (y * width + x) * 4
                if y < 60 {
                    rgba[o] = 240; rgba[o + 1] = 20; rgba[o + 2] = 20; rgba[o + 3] = 255
                } else {
                    rgba[o] = 20; rgba[o + 1] = 20; rgba[o + 2] = 240; rgba[o + 3] = 255
                }
            }
        }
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
        let iconRep = NSBitmapImageRep(cgImage: cgImage)
        let pngData = try XCTUnwrap(iconRep.representation(using: .png, properties: [:]))
        let iconURL = FileManager.default.temporaryDirectory
            .appendingPathComponent("crosspaste-card-flush-icon-\(UUID().uuidString).png")
        try pngData.write(to: iconURL)
        defer { try? FileManager.default.removeItem(at: iconURL) }

        let metrics = SearchWindowMetrics(searchWindowHeight: SearchWindowMetrics.defaultHeight)
        // Pre-warm ImageCache for both 1x and 2x display scales so rendering is synchronous.
        for scale in [1.0, 2.0] {
            let sizePx = max(Int((metrics.cardTitleHeight * scale).rounded()), 1)
            let req = SourceIconCropper.sideCardRequestSize(sizePx: sizePx)
            let exp = expectation(description: "warm icon cache \(scale)x")
            ImageCache.shared.loadImage(path: iconURL.path, maxPixelSize: req, transform: .sideCardCrop) { _ in
                exp.fulfill()
            }
            wait(for: [exp], timeout: 2.0)
        }

        let card = PasteCardViewModel(
            id: 202,
            createdAtMs: 1_700_000_000_000,
            kind: .text,
            preview: "Body text",
            title: "Very Long Clipboard Title That Should Truncate Before The Icon",
            sourceApp: "GreenApp",
            sourceIconPath: iconURL.path,
            thumbnailPath: nil,
            colorArgb: nil,
            fileCount: nil,
            charCount: 9,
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
            sizeBytes: 9,
            favorite: false,
            isRemote: false,
            isLoading: false
        )

        let view = PasteCardRowView(
            card: card,
            index: 0,
            metrics: metrics,
            isSelected: false,
            showTop9: false,
            relativeTime: "now",
            tags: [],
            connectedDevices: [],
            onSelect: {},
            onDoubleTap: {},
            onCopy: {},
            onPaste: { _ in },
            onOpenDetail: {},
            onToggleTag: { _ in },
            onDelete: {}
        )

        let size = NSSize(width: metrics.cardSize, height: metrics.cardSize)
        let window = NSWindow(
            contentRect: NSRect(origin: NSPoint(x: -2000, y: -2000), size: size),
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        window.isOpaque = false
        window.backgroundColor = .clear

        let hosting = NSHostingView(rootView: view)
        hosting.frame = NSRect(origin: .zero, size: size)
        window.contentView = hosting
        window.layoutIfNeeded()
        hosting.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.1))

        guard let rep = hosting.bitmapImageRepForCachingDisplay(in: hosting.bounds) else {
            XCTFail("Failed to allocate bitmap image rep")
            return
        }
        hosting.cacheDisplay(in: hosting.bounds, to: rep)

        let scaleX = Double(rep.pixelsWide) / Double(metrics.cardSize)
        let scaleY = Double(rep.pixelsHigh) / Double(metrics.cardSize)

        // Sample right next to the trailing edge in the upper half (2pt from right, 30% down titleHeader)
        // and near the bottom of titleHeader (10pt from right, 3pt above titleHeader bottom).
        // The upper sample must be red-dominant and the bottom sample blue-dominant, proving zero
        // trailing padding, full cardTitleHeight vertical fill, and correct top-to-bottom orientation.
        let rightEdgeX = Int((Double(metrics.cardSize) - 2.0) * scaleX)
        let rightEdgeY = Int((Double(metrics.cardTitleHeight) * 0.3) * scaleY)
        let rightEdgeColor = try XCTUnwrap(rep.colorAt(x: rightEdgeX, y: rightEdgeY)?.usingColorSpace(.deviceRGB))
        XCTAssertGreaterThan(
            rightEdgeColor.redComponent - rightEdgeColor.blueComponent,
            0.4,
            "Upper right edge should render top red half of cropped icon flush against right edge"
        )

        let bottomHeaderX = Int((Double(metrics.cardSize) - 10.0) * scaleX)
        let bottomHeaderY = Int((Double(metrics.cardTitleHeight) - 3.0) * scaleY)
        let bottomOfHeaderColor = try XCTUnwrap(rep.colorAt(x: bottomHeaderX, y: bottomHeaderY)?.usingColorSpace(.deviceRGB))
        XCTAssertGreaterThan(
            bottomOfHeaderColor.blueComponent - bottomOfHeaderColor.redComponent,
            0.4,
            "Bottom of title header should render bottom blue half of cropped icon spanning full cardTitleHeight"
        )

        // Meanwhile, the top-right outer corner pixel must still be clipped transparent by the 10pt card corner radius.
        let topRightCornerAlpha = rep.colorAt(x: rep.pixelsWide - 1, y: 0)?.alphaComponent ?? 1.0
        XCTAssertLessThan(topRightCornerAlpha, 0.25)
    }

    func testSideCardDisplaySizeCapsWideIconsAndPreservesSquareFullHeight() {
        let metrics = SearchWindowMetrics(searchWindowHeight: SearchWindowMetrics.defaultHeight)
        let maxWidth = metrics.cardSize * SearchWindowMetrics.maxSideIconWidthRatio

        // Normal square icon after sideCardCrop (76x66): fills full cardTitleHeight without hitting cap.
        let square = SourceIconCropper.sideCardDisplaySize(
            imageSize: CGSize(width: 76, height: 66),
            titleHeight: metrics.cardTitleHeight,
            maxWidth: maxWidth
        )
        XCTAssertEqual(square.height, metrics.cardTitleHeight, accuracy: 0.01)
        XCTAssertEqual(square.width, metrics.cardTitleHeight * (76.0 / 66.0), accuracy: 0.01)
        XCTAssertLessThan(square.width, maxWidth)

        // Wide 400x80 icon after crop (352x61): capped at maxWidth and scaled down proportionally.
        let wide = SourceIconCropper.sideCardDisplaySize(
            imageSize: CGSize(width: 352, height: 61),
            titleHeight: metrics.cardTitleHeight,
            maxWidth: maxWidth
        )
        XCTAssertEqual(wide.width, maxWidth, accuracy: 0.01)
        XCTAssertEqual(wide.height, maxWidth * (61.0 / 352.0), accuracy: 0.01)
        XCTAssertLessThan(wide.height, metrics.cardTitleHeight)
    }

    @MainActor
    func testPasteCardRowViewWithWideSourceIconPreservesTitleAndTimeArea() throws {
        // Create a panoramic 400x80 bright red PNG (simulating a wide Linux desktop entry icon).
        let width = 400
        let height = 80
        var rgba = [UInt8](repeating: 0, count: width * height * 4)
        for y in 0..<height {
            for x in 0..<width {
                let o = (y * width + x) * 4
                rgba[o] = 240; rgba[o + 1] = 20; rgba[o + 2] = 20; rgba[o + 3] = 255
            }
        }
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
        let iconRep = NSBitmapImageRep(cgImage: cgImage)
        let pngData = try XCTUnwrap(iconRep.representation(using: .png, properties: [:]))
        let iconURL = FileManager.default.temporaryDirectory
            .appendingPathComponent("crosspaste-wide-icon-\(UUID().uuidString).png")
        try pngData.write(to: iconURL)
        defer { try? FileManager.default.removeItem(at: iconURL) }

        let metrics = SearchWindowMetrics(searchWindowHeight: SearchWindowMetrics.defaultHeight)
        for scale in [1.0, 2.0] {
            let sizePx = max(Int((metrics.cardTitleHeight * scale).rounded()), 1)
            let req = SourceIconCropper.sideCardRequestSize(sizePx: sizePx)
            let exp = expectation(description: "warm wide icon cache \(scale)x")
            ImageCache.shared.loadImage(path: iconURL.path, maxPixelSize: req, transform: .sideCardCrop) { _ in
                exp.fulfill()
            }
            wait(for: [exp], timeout: 2.0)
        }

        let card = PasteCardViewModel(
            id: 203,
            createdAtMs: 1_700_000_000_000,
            kind: .text,
            preview: "Body text",
            title: "Clipboard Title",
            sourceApp: "WideLinuxApp",
            sourceIconPath: iconURL.path,
            thumbnailPath: nil,
            colorArgb: nil,
            fileCount: nil,
            charCount: 9,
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
            sizeBytes: 9,
            favorite: false,
            isRemote: false,
            isLoading: false
        )

        let view = PasteCardRowView(
            card: card,
            index: 0,
            metrics: metrics,
            isSelected: false,
            showTop9: false,
            relativeTime: "2m ago",
            tags: [],
            connectedDevices: [],
            onSelect: {},
            onDoubleTap: {},
            onCopy: {},
            onPaste: { _ in },
            onOpenDetail: {},
            onToggleTag: { _ in },
            onDelete: {}
        )

        let size = NSSize(width: metrics.cardSize, height: metrics.cardSize)
        let window = NSWindow(
            contentRect: NSRect(origin: NSPoint(x: -2000, y: -2000), size: size),
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        window.isOpaque = false
        window.backgroundColor = .clear

        let hosting = NSHostingView(rootView: view)
        hosting.frame = NSRect(origin: .zero, size: size)
        window.contentView = hosting
        window.layoutIfNeeded()
        hosting.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.1))

        guard let rep = hosting.bitmapImageRepForCachingDisplay(in: hosting.bounds) else {
            XCTFail("Failed to allocate bitmap image rep")
            return
        }
        hosting.cacheDisplay(in: hosting.bounds, to: rep)

        let scaleX = Double(rep.pixelsWide) / Double(metrics.cardSize)
        let scaleY = Double(rep.pixelsHigh) / Double(metrics.cardSize)

        // The wide icon must still render flush at the right edge (vertical center of header).
        let rightCenterX = Int((Double(metrics.cardSize) - 2.0) * scaleX)
        let rightCenterY = Int((Double(metrics.cardTitleHeight) * 0.5) * scaleY)
        let rightCenterColor = try XCTUnwrap(rep.colorAt(x: rightCenterX, y: rightCenterY)?.usingColorSpace(.deviceRGB))
        XCTAssertGreaterThan(rightCenterColor.redComponent - rightCenterColor.blueComponent, 0.4)

        // The left half of the title header (x in [16..100]pt) must NOT be covered by the wide red
        // icon — it should contain rendered title/time text contrasting with the header background.
        let bgX = Int(4.0 * scaleX)
        let bgY = Int((Double(metrics.cardTitleHeight) * 0.5) * scaleY)
        let bgColor = try XCTUnwrap(rep.colorAt(x: bgX, y: bgY)?.usingColorSpace(.deviceRGB))

        var titleTextPixels = 0
        let scanMinX = Int(16.0 * scaleX)
        let scanMaxX = Int(100.0 * scaleX)
        let scanMinY = Int(8.0 * scaleY)
        let scanMaxY = Int((Double(metrics.cardTitleHeight) - 8.0) * scaleY)
        for y in scanMinY..<scanMaxY {
            for x in scanMinX..<scanMaxX {
                if let c = rep.colorAt(x: x, y: y)?.usingColorSpace(.deviceRGB) {
                    let diff = abs(c.redComponent - bgColor.redComponent)
                        + abs(c.greenComponent - bgColor.greenComponent)
                        + abs(c.blueComponent - bgColor.blueComponent)
                    if diff > 0.35 {
                        titleTextPixels += 1
                    }
                }
            }
        }
        XCTAssertGreaterThan(
            titleTextPixels,
            20,
            "Title and relative time must remain visibly rendered when source icon is wide (400x80)"
        )
    }

    func testImageCacheCoalescesConcurrentSourceIconCropsAndIsolatesFromThumbnailEviction() throws {
        // Write a 100x100 PNG with 10px transparent padding to a temp file.
        let width = 100
        let height = 100
        var rgba = [UInt8](repeating: 0, count: width * height * 4)
        for y in 10..<90 {
            for x in 10..<90 {
                let o = (y * width + x) * 4
                rgba[o] = 30; rgba[o + 1] = 160; rgba[o + 2] = 240; rgba[o + 3] = 255
            }
        }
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
        let iconURL = FileManager.default.temporaryDirectory
            .appendingPathComponent("crosspaste-singleflight-icon-\(UUID().uuidString).png")
        try pngData.write(to: iconURL)
        defer { try? FileManager.default.removeItem(at: iconURL) }

        // Small thumbnail limit (2) verifies thumbnail pressure cannot evict cropped source icons.
        let cache = ImageCache(thumbnailCountLimit: 2, maxSourceIconEntries: 32)
        let requestCount = 20
        var expectations: [XCTestExpectation] = []
        var results = Array<NSImage?>(repeating: nil, count: requestCount)

        for i in 0..<requestCount {
            let exp = expectation(description: "concurrent crop \(i)")
            expectations.append(exp)
            cache.loadImage(path: iconURL.path, maxPixelSize: 100, transform: .sideCardCrop) { img in
                results[i] = img
                exp.fulfill()
            }
        }
        wait(for: expectations, timeout: 3.0)

        XCTAssertEqual(cache.decodeCount, 1, "Concurrent requests for identical icon must only decode/crop once")
        let first = try XCTUnwrap(results[0])
        XCTAssertEqual(first.size, NSSize(width: 76, height: 66))
        for img in results {
            XCTAssertTrue(img === first, "All callers must reuse the exact same cropped NSImage instance")
        }

        // Fill thumbnail cache well past thumbnailCountLimit (2) with `.none` decodes.
        var thumbExps: [XCTestExpectation] = []
        for size in [40, 50, 60, 70, 80] {
            let exp = expectation(description: "thumb \(size)")
            thumbExps.append(exp)
            cache.loadImage(path: iconURL.path, maxPixelSize: size, transform: .none) { _ in
                exp.fulfill()
            }
        }
        wait(for: thumbExps, timeout: 3.0)

        // Cropped source icon must remain cached and never re-crop.
        let decodeCountBefore = cache.decodeCount
        let cachedAgain = cache.cachedImage(forPath: iconURL.path, maxPixelSize: 100, transform: .sideCardCrop)
        XCTAssertTrue(cachedAgain === first)
        XCTAssertEqual(cache.decodeCount, decodeCountBefore)
    }

    func testTrayIconLoaderLoadsTemplateMenuBarIcon() throws {
        let icon = try XCTUnwrap(TrayIconLoader.loadMenuBarIcon())
        XCTAssertTrue(icon.isTemplate, "macOS menu bar tray icon must be a template image")
        XCTAssertEqual(icon.size, TrayIconLoader.iconPointSize)
        XCTAssertEqual(icon.accessibilityDescription, "CrossPaste")
    }

    func testStatusBarClickRouterPrimaryTogglesPanelAndSecondaryOpensMenu() {
        XCTAssertEqual(
            StatusBarClickRouter.action(for: .leftMouseUp, modifierFlags: []),
            .togglePanel
        )
        XCTAssertEqual(
            StatusBarClickRouter.action(for: .leftMouseDown, modifierFlags: []),
            .togglePanel
        )
        XCTAssertEqual(
            StatusBarClickRouter.action(for: nil, modifierFlags: []),
            .togglePanel
        )
        XCTAssertEqual(
            StatusBarClickRouter.action(for: .rightMouseUp, modifierFlags: []),
            .showMenu
        )
        XCTAssertEqual(
            StatusBarClickRouter.action(for: .rightMouseDown, modifierFlags: []),
            .showMenu
        )
        XCTAssertEqual(
            StatusBarClickRouter.action(for: .leftMouseUp, modifierFlags: [.control]),
            .showMenu
        )
    }

    func testDefaultTagColorAndPillMetricsMatchKotlinPasteTag() {
        XCTAssertEqual(SearchWindowMetrics.defaultTagColors.count, 8)
        XCTAssertEqual(SearchWindowMetrics.defaultTagColor(forNextSortOrder: 0), 0xFFFF_9500)
        XCTAssertEqual(SearchWindowMetrics.defaultTagColor(forNextSortOrder: 3), 0xFF00_7AFF)
        XCTAssertEqual(SearchWindowMetrics.defaultTagColor(forNextSortOrder: 7), 0xFFFF_3B30)
        XCTAssertGreaterThan(
            SearchWindowMetrics.tagAddChipMinWidth,
            SearchWindowMetrics.tagChipHeight,
            "Add-tag button must remain pill-shaped (wider than tall) at the same height as tag chips"
        )
    }

    @MainActor
    func testInlineCreateTagPrefillsUnnamedColorAndCommitsOrCancels() async throws {
        let host = FakeAppHost()
        let existing = PasteTagViewModel(id: 1, name: "review", color: 0xFFFF_9500, sortOrder: 3)
        host.tagsValue = [existing]

        let created = LockedBox<[(String, Int64)]>([])
        host.createTagHandler = { name, color in
            created.withLock { $0.append((name, color)) }
            let next = PasteTagViewModel(id: 2, name: name, color: color, sortOrder: 4)
            host.tagsValue = [existing, next]
            return next
        }

        let store = HistoryStore(pageSize: 10)
        store.activateSubscription(host: host)
        try await Task.sleep(for: .milliseconds(40))

        // Keyboard activation on the trailing "+" pill starts inline creation.
        store.focusZone(.tagBar, tagBarAtEnd: true)
        XCTAssertEqual(store.highlightedTagIndex, 1)
        store.activateHighlightedTag()

        XCTAssertEqual(
            store.draftNewTag,
            DraftNewTag(
                name: SearchWindowMetrics.defaultNewTagName,
                color: SearchWindowMetrics.defaultTagColor(forNextSortOrder: 3),
                sortOrder: 4
            )
        )
        XCTAssertNil(store.editingTagId)
        XCTAssertTrue(store.isEditingTag)

        // Blank submit cancels without creating and returns focus to pasteList.
        store.commitNewTag(name: "   ")
        try await Task.sleep(for: .milliseconds(40))
        XCTAssertNil(store.draftNewTag)
        XCTAssertFalse(store.isEditingTag)
        XCTAssertEqual(store.focusedZone, .pasteList)
        XCTAssertTrue(created.withLock { $0.isEmpty })

        // Non-blank submit creates the tag with the drafted color and returns focus to pasteList.
        store.startCreatingTag()
        store.commitNewTag(name: "  Work  ")
        try await Task.sleep(for: .milliseconds(40))

        XCTAssertNil(store.draftNewTag)
        XCTAssertEqual(store.focusedZone, .pasteList)
        let recorded = created.withLock { $0 }
        XCTAssertEqual(recorded.count, 1)
        XCTAssertEqual(recorded[0].0, "Work")
        XCTAssertEqual(recorded[0].1, 0xFF00_7AFF)
        XCTAssertEqual(store.tags.map(\.name), ["review", "Work"])
    }

    @MainActor
    func testInlineRenameTagCommitsDeletesOnBlankAndResetsOnClose() async throws {
        let host = FakeAppHost()
        let tag = PasteTagViewModel(id: 7, name: "review", color: 0xFFFF_9500, sortOrder: 1)
        host.tagsValue = [tag]

        let store = HistoryStore(pageSize: 10)
        store.activateSubscription(host: host)
        try await Task.sleep(for: .milliseconds(40))

        // Starting rename clears any draft new tag.
        store.startCreatingTag()
        XCTAssertNotNil(store.draftNewTag)
        store.startEditingTag(7)
        XCTAssertNil(store.draftNewTag)
        XCTAssertEqual(store.editingTagId, 7)

        // Cancel leaves tag unchanged and restores pasteList focus.
        store.cancelTagEditing(restorePasteListFocus: true)
        XCTAssertNil(store.editingTagId)
        XCTAssertEqual(store.focusedZone, .pasteList)
        XCTAssertEqual(store.tags.first?.name, "review")

        // Non-blank rename updates tag and restores pasteList focus.
        store.startEditingTag(7)
        store.commitTagRename(tagId: 7, name: "  docs  ")
        try await Task.sleep(for: .milliseconds(40))
        XCTAssertNil(store.editingTagId)
        XCTAssertEqual(store.focusedZone, .pasteList)
        XCTAssertEqual(store.tags.first?.name, "docs")

        // Blank rename deletes tag (matching Kotlin SearchTagItem.onSubmitName).
        store.startEditingTag(7)
        store.commitTagRename(tagId: 7, name: "   ")
        try await Task.sleep(for: .milliseconds(40))
        XCTAssertNil(store.editingTagId)
        XCTAssertEqual(store.focusedZone, .pasteList)
        XCTAssertTrue(store.tags.isEmpty)

        // resetSearch and deactivateSubscription both clear active inline tag editing.
        store.startCreatingTag()
        XCTAssertTrue(store.isEditingTag)
        store.resetSearch()
        XCTAssertFalse(store.isEditingTag)

        store.startCreatingTag()
        XCTAssertTrue(store.isEditingTag)
        store.deactivateSubscription()
        XCTAssertFalse(store.isEditingTag)
    }

    @MainActor
    func testInlineRenameBlankFocusLossCancelsWithoutDeletingWhileEnterDeletes() async throws {
        func findTextFields(in view: NSView) -> [NSTextField] {
            var result: [NSTextField] = []
            if let field = view as? NSTextField {
                result.append(field)
            }
            for subview in view.subviews {
                result.append(contentsOf: findTextFields(in: subview))
            }
            return result
        }

        let host = FakeAppHost()
        let tag = PasteTagViewModel(id: 9, name: "review", color: 0xFFFF_9500, sortOrder: 1)
        host.tagsValue = [tag]

        let store = HistoryStore(pageSize: 10)
        store.activateSubscription(host: host)
        try await Task.sleep(for: .milliseconds(40))

        let panel = CrossPastePanel(
            contentRect: NSRect(x: 0, y: 0, width: 1200, height: SearchWindowMetrics.defaultHeight)
        )
        let hosting = NSHostingView(
            rootView: HistoryPanelView(
                store: store,
                focusToken: 1,
                onSelectPaste: { _, _ in },
                onClose: {}
            )
        )
        hosting.frame = NSRect(origin: .zero, size: panel.frame.size)
        panel.contentView = hosting
        panel.orderFrontRegardless()
        panel.makeKey()
        defer { panel.orderOut(nil) }

        // 1. Start inline rename, clear text, then lose focus -> must cancel and keep tag intact.
        store.startEditingTag(9)
        try await Task.sleep(for: .milliseconds(80))
        hosting.layoutSubtreeIfNeeded()

        let inlineField1 = try XCTUnwrap(
            findTextFields(in: hosting).first(where: { $0.stringValue == "review" })
        )
        if inlineField1.currentEditor() == nil {
            panel.makeFirstResponder(inlineField1)
        }
        let editor1 = try XCTUnwrap(inlineField1.currentEditor() as? NSTextView)
        editor1.string = "   "
        editor1.didChangeText()
        panel.makeFirstResponder(nil)
        try await Task.sleep(for: .milliseconds(80))

        XCTAssertNil(store.editingTagId)
        XCTAssertEqual(store.tags.map(\.id), [9], "Blank focus loss must not delete an existing tag")
        XCTAssertEqual(store.tags.first?.name, "review")

        // 2. Start inline rename again, clear text, then submit via Enter -> deletes tag.
        store.startEditingTag(9)
        try await Task.sleep(for: .milliseconds(80))
        hosting.layoutSubtreeIfNeeded()

        let inlineField2 = try XCTUnwrap(
            findTextFields(in: hosting).first(where: { $0.stringValue == "review" })
        )
        if inlineField2.currentEditor() == nil {
            panel.makeFirstResponder(inlineField2)
        }
        let editor2 = try XCTUnwrap(inlineField2.currentEditor() as? NSTextView)
        editor2.string = "   "
        editor2.didChangeText()
        let returnEvent = try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown,
                location: .zero,
                modifierFlags: [],
                timestamp: 0,
                windowNumber: panel.windowNumber,
                context: nil,
                characters: "\r",
                charactersIgnoringModifiers: "\r",
                isARepeat: false,
                keyCode: 36
            )
        )
        editor2.keyDown(with: returnEvent)
        try await Task.sleep(for: .milliseconds(80))

        XCTAssertNil(store.editingTagId)
        XCTAssertTrue(store.tags.isEmpty, "Explicit Enter on blank rename should delete the tag")
    }

    @MainActor
    func testUpdateTagColorUpdatesTagSwatchInStore() async throws {
        let host = FakeAppHost()
        let tag = PasteTagViewModel(id: 5, name: "review", color: 0xFFFF_9500, sortOrder: 1)
        host.tagsValue = [tag]

        let store = HistoryStore(pageSize: 10)
        store.activateSubscription(host: host)
        try await Task.sleep(for: .milliseconds(40))

        XCTAssertEqual(store.tags.first?.color, 0xFFFF_9500)
        store.updateTagColor(tagId: 5, color: 0xFF00_7AFF)
        try await Task.sleep(for: .milliseconds(40))

        XCTAssertEqual(store.tags.first?.color, 0xFF00_7AFF)
    }

    @MainActor
    func testLocaleStoreLoadsTenLocalesSupportsRtlAndFormatsArgs() throws {
        let localeStore = LocaleStore()
        XCTAssertEqual(localeStore.supportedLocales.count, 10)
        XCTAssertEqual(localeStore.snapshot.locale, "en")
        XCTAssertEqual(localeStore.swiftUILayoutDirection, .leftToRight)
        XCTAssertEqual(localeStore.t("character_count", ["count": "18"]), "18 characters")

        try localeStore.setLocale("zh_hant")
        XCTAssertEqual(localeStore.snapshot.locale, "zh-Hant")
        XCTAssertEqual(localeStore.snapshot.legacyCode, "zh_hant")
        XCTAssertEqual(localeStore.t("current_language"), "繁體中文")

        try localeStore.setLocale("fa")
        XCTAssertEqual(localeStore.snapshot.locale, "fa")
        XCTAssertEqual(localeStore.swiftUILayoutDirection, .rightToLeft)
        XCTAssertEqual(localeStore.appKitLayoutDirection, .rightToLeft)
        XCTAssertEqual(localeStore.t("quick_preview"), "پیش‌نمایش سریع")
    }

    func testSearchWindowKeyRouterFlipsHorizontalArrowsInRtlLayout() {
        XCTAssertEqual(
            SearchWindowKeyRouter.resolve(
                phase: .bubble,
                state: SearchKeyState(zone: .pasteList, isRightToLeft: true),
                stroke: SearchKeyStroke(key: .left)
            ),
            .selectNext
        )
        XCTAssertEqual(
            SearchWindowKeyRouter.resolve(
                phase: .bubble,
                state: SearchKeyState(zone: .pasteList, isRightToLeft: true),
                stroke: SearchKeyStroke(key: .right)
            ),
            .selectPrev
        )
        XCTAssertEqual(
            SearchWindowKeyRouter.resolve(
                phase: .preview,
                state: SearchKeyState(zone: .tagBar, isRightToLeft: true),
                stroke: SearchKeyStroke(key: .left)
            ),
            .highlightNextTag
        )
        XCTAssertEqual(
            SearchWindowKeyRouter.resolve(
                phase: .preview,
                state: SearchKeyState(zone: .tagBar, isRightToLeft: true),
                stroke: SearchKeyStroke(key: .right)
            ),
            .highlightPrevTag
        )
        XCTAssertEqual(
            SearchWindowKeyRouter.resolve(
                phase: .preview,
                state: SearchKeyState(
                    zone: .searchInput,
                    isSearchCaretAtEnd: true,
                    isSearchEmpty: true,
                    isRightToLeft: true
                ),
                stroke: SearchKeyStroke(key: .left)
            ),
            .focusTypeFilter
        )
        XCTAssertNil(
            SearchWindowKeyRouter.resolve(
                phase: .preview,
                state: SearchKeyState(
                    zone: .searchInput,
                    isSearchCaretAtEnd: true,
                    isSearchEmpty: false,
                    isRightToLeft: true
                ),
                stroke: SearchKeyStroke(key: .left)
            ),
            "Non-empty RTL search field must leave physical left arrow to AppKit for bidirectional editing"
        )
        XCTAssertEqual(
            SearchWindowKeyRouter.resolve(
                phase: .preview,
                state: SearchKeyState(zone: .typeFilter, isRightToLeft: true),
                stroke: SearchKeyStroke(key: .right)
            ),
            .focusSearchInput
        )
        XCTAssertEqual(
            SearchWindowKeyRouter.resolve(
                phase: .preview,
                state: SearchKeyState(zone: .settings, isRightToLeft: true),
                stroke: SearchKeyStroke(key: .right)
            ),
            .focusTagBarEnd
        )
    }

    @MainActor
    func testImeSearchFieldUpdatesPlaceholderWhenLocaleChanges() {
        func findTextField(in view: NSView) -> NSTextField? {
            if let field = view as? NSTextField { return field }
            for subview in view.subviews {
                if let found = findTextField(in: subview) { return found }
            }
            return nil
        }

        let hostView = NSHostingView(
            rootView: IMESearchField(
                text: .constant(""),
                placeholder: "Search clipboard",
                focusToken: 0,
                isFocused: false,
                onCommand: { _ in }
            )
        )
        hostView.frame = NSRect(x: 0, y: 0, width: 300, height: 36)
        hostView.layoutSubtreeIfNeeded()
        let field = findTextField(in: hostView)
        XCTAssertEqual(field?.placeholderString, "Search clipboard")

        hostView.rootView = IMESearchField(
            text: .constant(""),
            placeholder: "搜索剪贴板",
            focusToken: 0,
            isFocused: false,
            onCommand: { _ in }
        )
        hostView.layoutSubtreeIfNeeded()
        XCTAssertEqual(field?.placeholderString, "搜索剪贴板")
    }

    func testMainWindowMetricsClampsHeightAndPreservesWidth() {
        let normal = MainWindowMetrics.clampedSize(forUsableScreenHeight: 900)
        XCTAssertEqual(normal.width, 600)
        XCTAssertEqual(normal.height, 700)

        let small = MainWindowMetrics.clampedSize(forUsableScreenHeight: 600)
        XCTAssertEqual(small.width, 600)
        XCTAssertEqual(small.height, 568) // 600 - 32

        let centered = MainWindowMetrics.centeredFrame(in: NSRect(x: 0, y: 0, width: 1440, height: 900))
        XCTAssertEqual(centered, NSRect(x: 420, y: 100, width: 600, height: 700))

        // Re-clamp on a smaller screen while preserving top-left position when in bounds.
        let dragged = NSRect(x: 120, y: 200, width: 600, height: 700)
        let reclamped = MainWindowMetrics.reclampedFrame(
            preservingTopLeftOf: dragged,
            in: NSRect(x: 0, y: 0, width: 1280, height: 640)
        )
        XCTAssertEqual(reclamped.width, 600)
        XCTAssertEqual(reclamped.height, 608)
        XCTAssertEqual(reclamped.origin.x, 120)
        XCTAssertGreaterThanOrEqual(reclamped.origin.y, 0)
        XCTAssertLessThanOrEqual(reclamped.maxY, 640)
    }

    func testMainWindowDockIconPolicyMatchesKotlin() {
        XCTAssertTrue(MainWindowMetrics.shouldShowDockIcon(mainWindowVisible: true, showDockIconConfig: true))
        XCTAssertFalse(MainWindowMetrics.shouldShowDockIcon(mainWindowVisible: true, showDockIconConfig: false))
        XCTAssertFalse(MainWindowMetrics.shouldShowDockIcon(mainWindowVisible: false, showDockIconConfig: true))
        XCTAssertFalse(MainWindowMetrics.shouldShowDockIcon(mainWindowVisible: false, showDockIconConfig: false))
    }

    @MainActor
    func testMainWindowRouterNavigationAndSidebarRootHighlight() {
        let router = MainWindowRouter(initialRoute: .settings)
        XCTAssertFalse(router.canNavigateBack)
        XCTAssertEqual(router.sidebarRoot, .settings)

        router.navigate(to: .appearanceSettings)
        XCTAssertTrue(router.canNavigateBack)
        XCTAssertEqual(router.currentRoute, .appearanceSettings)
        XCTAssertEqual(router.sidebarRoot, .settings)

        router.navigateBack()
        XCTAssertFalse(router.canNavigateBack)
        XCTAssertEqual(router.currentRoute, .settings)

        router.navigateAndClearStack(to: .about)
        XCTAssertFalse(router.canNavigateBack)
        XCTAssertEqual(router.currentRoute, .about)
        XCTAssertEqual(router.sidebarRoot, .about)
    }

    @MainActor
    func testSettingsStoreUpdatesFieldsAndClampsSearchWindowHeight() {
        let store = SettingsStore(allowOfflineMutations: true)
        XCTAssertEqual(store.snapshot.themeMode, .system)
        XCTAssertTrue(store.snapshot.showDockIcon)

        XCTAssertTrue(store.update(SettingsPatch(
            themeMode: .dark,
            searchWindowHeight: 500,
            showDockIcon: false,
            pastePanelButtonSize: .small
        )))
        XCTAssertEqual(store.snapshot.themeMode, .dark)
        XCTAssertEqual(store.snapshot.searchWindowHeight, UInt32(SearchWindowMetrics.maxHeight))
        XCTAssertFalse(store.snapshot.showDockIcon)
        XCTAssertEqual(store.snapshot.pastePanelButtonSize, .small)
    }

    @MainActor
    func testSettingsStoreRejectsDetachedUpdatesByDefault() {
        let store = SettingsStore()
        XCTAssertFalse(store.isAttached)
        XCTAssertFalse(store.update(SettingsPatch(themeMode: .dark)))
        XCTAssertEqual(store.snapshot.themeMode, .system)
        XCTAssertNotNil(store.lastErrorMessage)
    }

    @MainActor
    func testFirstHeightPreviewUsesRequestedHeightInsteadOfPersistedHeight() {
        let fakeHost = FakeAppHost()
        let lifecycle = AppLifecycleController(hostFactory: { fakeHost })
        let started = expectation(description: "host started")
        lifecycle.start { _ in started.fulfill() }
        wait(for: [started], timeout: 2.0)

        let historyStore = HistoryStore()
        let controller = FloatingPanelController(store: historyStore, lifecycle: lifecycle)

        controller.showHeightPreview(height: 400)
        XCTAssertEqual(historyStore.searchWindowHeight, 400)

        // Persisted height updates arriving during preview must not override the dragged preview height.
        controller.updateConfiguredHeight(332)
        XCTAssertEqual(historyStore.searchWindowHeight, 400)

        controller.hideHeightPreview(restoringHeight: 332)
        XCTAssertEqual(historyStore.searchWindowHeight, 332)
    }

    func testVerticalScrollbarMetricsCalculatesThumbHeightOffsetAndReverseMapping() {
        let nonScrollable = VerticalScrollbarMetrics(
            contentOffsetY: 0,
            viewportHeight: 636,
            contentHeight: 560,
            trackHeight: 628
        )
        XCTAssertFalse(nonScrollable.isScrollable)
        XCTAssertEqual(nonScrollable.thumbHeight, 0)
        XCTAssertEqual(nonScrollable.thumbOffsetY, 0)

        let atStart = VerticalScrollbarMetrics(
            contentOffsetY: 0,
            viewportHeight: 500,
            contentHeight: 1000,
            trackHeight: 400
        )
        XCTAssertTrue(atStart.isScrollable)
        XCTAssertEqual(atStart.maxScrollOffset, 500, accuracy: 0.01)
        XCTAssertEqual(atStart.thumbHeight, 200, accuracy: 0.01)
        XCTAssertEqual(atStart.thumbOffsetY, 0, accuracy: 0.01)

        let atMid = VerticalScrollbarMetrics(
            contentOffsetY: 250,
            viewportHeight: 500,
            contentHeight: 1000,
            trackHeight: 400
        )
        XCTAssertEqual(atMid.thumbOffsetY, 100, accuracy: 0.01)

        let atEnd = VerticalScrollbarMetrics(
            contentOffsetY: 500,
            viewportHeight: 500,
            contentHeight: 1000,
            trackHeight: 400
        )
        XCTAssertEqual(atEnd.thumbOffsetY, 200, accuracy: 0.01)

        let clamped = VerticalScrollbarMetrics(
            contentOffsetY: 0,
            viewportHeight: 200,
            contentHeight: 20000,
            trackHeight: 400
        )
        XCTAssertEqual(clamped.thumbHeight, VerticalScrollbarMetrics.minThumbHeight, accuracy: 0.01)

        XCTAssertEqual(
            VerticalScrollbarMetrics.contentOffsetY(
                forThumbOffsetY: 100,
                thumbHeight: 200,
                trackHeight: 400,
                maxScrollOffset: 500
            ),
            250,
            accuracy: 0.01
        )
    }

    @MainActor
    func testVerticalScrollControllerStaysHiddenAtRestAndRevealsOnlyOnScroll() async throws {
        let controller = VerticalScrollController(hideDelayNanoseconds: 40_000_000)

        // Overflowing initial layout must NOT show the scrollbar by default.
        controller.updateMetrics(contentOffsetY: 0, viewportHeight: 500, contentHeight: 1200)
        XCTAssertTrue(controller.isScrollable)
        XCTAssertFalse(controller.isScrollbarVisible)

        // Hovering at rest must NOT reveal the scrollbar.
        controller.setHovered(true)
        XCTAssertFalse(controller.isScrollbarVisible)
        controller.setHovered(false)

        // Scrolling reveals the scrollbar and auto-hides after delay.
        controller.updateMetrics(contentOffsetY: 120, viewportHeight: 500, contentHeight: 1200)
        XCTAssertTrue(controller.isScrollbarVisible)
        try await Task.sleep(nanoseconds: 120_000_000)
        XCTAssertFalse(controller.isScrollbarVisible)

        // Attaching a fresh NSScrollView suppresses native scrollers and stays hidden at rest.
        let scrollView = NSScrollView(frame: NSRect(x: 0, y: 0, width: 440, height: 500))
        scrollView.hasVerticalScroller = true
        scrollView.documentView = NSView(frame: NSRect(x: 0, y: 0, width: 440, height: 1200))
        controller.attach(scrollView: scrollView)
        XCTAssertFalse(scrollView.hasVerticalScroller)
        XCTAssertFalse(scrollView.hasHorizontalScroller)
        XCTAssertFalse(controller.isScrollbarVisible)

        // Live scroll reveals the scrollbar.
        controller.handleLiveScroll()
        XCTAssertTrue(controller.isScrollbarVisible)

        // Accessibility step scrolls down and back up within bounds.
        controller.scrollTo(offsetY: 0)
        XCTAssertEqual(controller.contentOffsetY, 0, accuracy: 0.5)
        controller.scrollByAccessibilityStep(increment: true)
        XCTAssertEqual(controller.contentOffsetY, 400, accuracy: 0.5)
        controller.scrollByAccessibilityStep(increment: false)
        XCTAssertEqual(controller.contentOffsetY, 0, accuracy: 0.5)

        // Non-scrollable content immediately hides it.
        controller.updateMetrics(contentOffsetY: 0, viewportHeight: 636, contentHeight: 560)
        XCTAssertFalse(controller.isScrollbarVisible)
    }

    func testBrandGithubIconRendersAndFakeHostVersionIs3_0_0() {
        XCTAssertEqual(FakeAppHost().appVersion(), "3.0.0")
        XCTAssertNotNil(CrossPasteIcon.brandGithub.nsImage(size: 18))
    }

    func testAnimatedCrossPasteGlyphGeometryMatchesSixStrokesAndPositiveLengths() {
        let geometry = CrossPasteGlyphMetrics.geometry
        XCTAssertEqual(geometry.strokes.count, 6)
        XCTAssertTrue(geometry.strokes.allSatisfy { $0.length > 0 })
        XCTAssertGreaterThan(geometry.totalLength, 2500)
        XCTAssertGreaterThan(geometry.shoulderAt, 0)
        XCTAssertLessThan(geometry.shoulderAt, geometry.totalLength)
    }

    @MainActor
    func testRecordSettingsStoreSourceExclusionsAndPatterns() {
        let store = SettingsStore(allowOfflineMutations: true)
        XCTAssertTrue(store.snapshot.enablePasteboardListening)
        XCTAssertTrue(store.snapshot.enableUrlPreview)
        XCTAssertTrue(store.snapshot.enableSoundEffect)
        XCTAssertTrue(store.snapshot.pastePrimaryTypeOnly)
        XCTAssertEqual(store.snapshot.sourceExclusions, [])
        XCTAssertEqual(store.snapshot.sourceExclusionPatterns, [])

        store.addSourceExclusion("1Password")
        store.addSourceExclusion("1Password")
        store.addSourceExclusion("Bitwarden")
        XCTAssertEqual(store.snapshot.sourceExclusions, ["1Password", "Bitwarden"])

        store.removeSourceExclusion("1Password")
        XCTAssertEqual(store.snapshot.sourceExclusions, ["Bitwarden"])

        XCTAssertFalse(store.addSourceExclusionPattern("   "))
        XCTAssertTrue(store.addSourceExclusionPattern("  bitw  "))
        XCTAssertFalse(store.addSourceExclusionPattern("BITW"))
        XCTAssertTrue(store.addSourceExclusionPattern("keepass"))
        XCTAssertEqual(store.snapshot.sourceExclusionPatterns, ["bitw", "keepass"])

        store.removeSourceExclusionPattern("bitw")
        XCTAssertEqual(store.snapshot.sourceExclusionPatterns, ["keepass"])
    }

    func testMacAppSourceResolverCandidatesAndAppURLResolution() {
        let merged = MacAppSourceResolver.mergedCandidates(
            historySources: ["Safari", "1Password", "Notes"],
            runningApps: ["Notes", "Terminal", "Bitwarden"],
            exclusions: ["1Password", "Bitwarden"]
        )
        XCTAssertEqual(merged, ["Notes", "Safari", "Terminal"])

        XCTAssertNil(MacAppSourceResolver.resolveAppSource(at: URL(fileURLWithPath: "/tmp/not-an-app.txt")))
        XCTAssertEqual(
            MacAppSourceResolver.resolveAppSource(at: URL(fileURLWithPath: "/Applications/FakeApp.app")),
            "FakeApp"
        )
        let calculatorURL = URL(fileURLWithPath: "/System/Applications/Calculator.app")
        if FileManager.default.fileExists(atPath: calculatorURL.path) {
            XCTAssertEqual(
                MacAppSourceResolver.resolveAppSource(at: calculatorURL, preferredLanguages: ["zh-Hans"]),
                "计算器"
            )
            XCTAssertEqual(
                MacAppSourceResolver.resolveAppSource(at: calculatorURL, preferredLanguages: ["en"]),
                "Calculator"
            )
        }
        XCTAssertEqual(MainWindowRoute.sourceControl.titleKey, "source_control_settings")
        XCTAssertEqual(MainWindowRoute.sourceControl.sidebarRoot, .settings)
    }

    @MainActor
    func testDeviceRoutesAndNotificationStoreLifecycle() {
        let deviceRoute = MainWindowRoute.deviceDetail("peer-1")
        XCTAssertEqual(deviceRoute.titleKey, "device_detail")
        XCTAssertEqual(deviceRoute.sidebarRoot, .devices)

        let nearbyRoute = MainWindowRoute.nearbyDeviceDetail("nearby-1")
        XCTAssertEqual(nearbyRoute.titleKey, "nearby_device_detail")
        XCTAssertEqual(nearbyRoute.sidebarRoot, .devices)

        let notificationStore = NotificationStore()
        notificationStore.pushLocal(
            title: "Device blocked",
            message: "Hidden from nearby list",
            messageType: .info,
            durationMs: nil
        )
        XCTAssertEqual(notificationStore.activeToasts.count, 1)
        let toastId = notificationStore.activeToasts[0].id
        notificationStore.dismiss(id: toastId)
        XCTAssertTrue(notificationStore.activeToasts.isEmpty)
    }

    private func makeTestPairedDevice(
        appInstanceId: String,
        name: String,
        connectState: DeviceConnectState = .unverified,
        isLegacyTransport: Bool = false
    ) -> PairedDeviceViewModel {
        PairedDeviceViewModel(
            appInstanceId: appInstanceId,
            deviceId: "dev-\(appInstanceId)",
            deviceName: name,
            noteName: nil,
            displayName: name,
            userName: "tester",
            appVersion: "3.0.0",
            platformKind: .macos,
            platformDisplayName: "macOS",
            platformVersion: "15.0",
            arch: "aarch64",
            connectHostAddress: "127.0.0.1",
            port: 12345,
            connectState: connectState,
            allowSend: true,
            allowReceive: true,
            versionRelation: .equalTo,
            isLegacyTransport: isLegacyTransport
        )
    }

    private func makeTestDevicesSnapshot(
        revision: UInt64,
        unverifiedDevice: PairedDeviceViewModel?,
        pairingSessions: [PairingSessionViewModel] = [],
        acceptanceOpenUntil: Int64 = 0,
        acceptanceLocked: Bool = false,
        showPairingCodeSeq: UInt64 = 0,
        qrCodePayload: String? = nil,
        qrCodeExpiresAt: Int64 = 0
    ) -> DevicesSnapshot {
        let base = DevicesStore.defaultSnapshot()
        return DevicesSnapshot(
            revision: revision,
            localDevice: base.localDevice,
            onlineDevices: [],
            offlineDevices: [],
            nearbyDevices: [],
            blockedDevices: [],
            searchingNearby: false,
            unverifiedDevice: unverifiedDevice,
            pairingSessions: pairingSessions,
            acceptanceOpenUntil: acceptanceOpenUntil,
            acceptanceLocked: acceptanceLocked,
            showPairingCodeSeq: showPairingCodeSeq,
            qrCodePayload: qrCodePayload,
            qrCodeExpiresAt: qrCodeExpiresAt
        )
    }

    @MainActor
    private func clickWindowPoint(_ point: CGPoint, in window: NSWindow) {
        let down = NSEvent.mouseEvent(
            with: .leftMouseDown,
            location: point,
            modifierFlags: [],
            timestamp: ProcessInfo.processInfo.systemUptime,
            windowNumber: window.windowNumber,
            context: nil,
            eventNumber: 1,
            clickCount: 1,
            pressure: 1.0
        )!
        let up = NSEvent.mouseEvent(
            with: .leftMouseUp,
            location: point,
            modifierFlags: [],
            timestamp: ProcessInfo.processInfo.systemUptime + 0.01,
            windowNumber: window.windowNumber,
            context: nil,
            eventNumber: 2,
            clickCount: 1,
            pressure: 0.0
        )!
        window.sendEvent(down)
        window.sendEvent(up)
    }

    @MainActor
    func testDevicesModalOverlaySwitchingUnverifiedDeviceStartsPairingForNextDevice() async {
        let host = FakeAppHost()
        let peerA = makeTestPairedDevice(appInstanceId: "peer-a", name: "Peer A")
        let peerB = makeTestPairedDevice(appInstanceId: "peer-b", name: "Peer B")
        host.currentDevicesSnapshot = makeTestDevicesSnapshot(revision: 1, unverifiedDevice: peerA)

        let store = DevicesStore()
        store.attach(host: host)
        let localeStore = LocaleStore()

        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 640, height: 520),
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        let hostingView = NSHostingView(
            rootView: DevicesModalOverlay(localeStore: localeStore, devicesStore: store)
                .frame(width: 640, height: 520)
        )
        hostingView.frame = NSRect(x: 0, y: 0, width: 640, height: 520)
        window.contentView = hostingView
        window.orderFrontRegardless()
        defer {
            window.orderOut(nil)
            window.contentView = nil
        }
        window.layoutIfNeeded()
        hostingView.layoutSubtreeIfNeeded()

        for _ in 0..<40 {
            if host.startedPairingPeers.contains("peer-a") { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(host.startedPairingPeers, ["peer-a"])

        host.lastDevicesListener?.onDevicesChanged(
            snapshot: makeTestDevicesSnapshot(revision: 2, unverifiedDevice: peerB)
        )
        for _ in 0..<40 {
            if host.startedPairingPeers.contains("peer-b") { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(host.startedPairingPeers, ["peer-a", "peer-b"])

        window.contentView = nil
        store.detach()
    }

    @MainActor
    func testDevicesModalOverlayScrimClickBlockedWhilePairingLoadingAndCancelsWhenIdle() async {
        let host = FakeAppHost()
        let peerA = makeTestPairedDevice(appInstanceId: "peer-a", name: "Peer A")
        host.currentDevicesSnapshot = makeTestDevicesSnapshot(revision: 1, unverifiedDevice: peerA)

        let startEntered = LockedBox(false)
        let allowStartFinish = DispatchSemaphore(value: 0)
        host.pairingStartHandler = { peerId in
            startEntered.withLock { $0 = true }
            _ = allowStartFinish.wait(timeout: .now() + 5)
            return .sessionReady(
                sessionId: "sess-\(peerId)",
                tokenGeneration: 1,
                pinExpiresAt: 9_999_999_999,
                peerKeyFingerprintDisplay: "ABCD 1234"
            )
        }

        let store = DevicesStore()
        store.attach(host: host)
        let localeStore = LocaleStore()

        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 640, height: 520),
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        let hostingView = NSHostingView(
            rootView: DevicesModalOverlay(localeStore: localeStore, devicesStore: store)
                .frame(width: 640, height: 520)
        )
        hostingView.frame = NSRect(x: 0, y: 0, width: 640, height: 520)
        window.contentView = hostingView
        window.orderFrontRegardless()
        defer {
            window.orderOut(nil)
            window.contentView = nil
        }
        window.layoutIfNeeded()
        hostingView.layoutSubtreeIfNeeded()

        // Wait until pairingV3Start is actually in flight (isLoading == true) without blocking MainActor.
        for _ in 0..<80 {
            if startEntered.withLock({ $0 }) { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertTrue(startEntered.withLock({ $0 }))

        // Click outside scrim while loading: must NOT dismiss or ignore verification.
        clickWindowPoint(CGPoint(x: 16, y: 16), in: window)
        try? await Task.sleep(nanoseconds: 120_000_000)
        XCTAssertTrue(host.ignoredVerifyPeers.isEmpty)
        XCTAssertTrue(host.cancelledPairingSessions.isEmpty)

        // Publish active session and let pairingV3Start finish so the dialog becomes idle.
        let activeSession = PairingSessionViewModel(
            sessionId: "sess-a",
            role: .initiator,
            peerDisplayName: "Peer A",
            peerAppInstanceId: "peer-a",
            peerKeyFingerprintDisplay: "ABCD 1234",
            pin: nil,
            pinExpiresAt: 9_999_999_999,
            tokenGeneration: 1,
            state: .pinAvailable,
            createdAt: 1
        )
        host.lastDevicesListener?.onDevicesChanged(
            snapshot: makeTestDevicesSnapshot(
                revision: 2,
                unverifiedDevice: peerA,
                pairingSessions: [activeSession]
            )
        )
        allowStartFinish.signal()
        try? await Task.sleep(nanoseconds: 150_000_000)

        // Now clicking outside scrim must go through cancelPairing() (cancel session + ignore verify).
        clickWindowPoint(CGPoint(x: 16, y: 16), in: window)
        for _ in 0..<40 {
            if host.ignoredVerifyPeers.contains("peer-a") { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(host.cancelledPairingSessions, ["sess-a"])
        XCTAssertEqual(host.ignoredVerifyPeers, ["peer-a"])

        window.contentView = nil
        store.detach()
    }

    private func makeTestPairingSession(
        id: String,
        role: PairingRole,
        state: PairingSessionState,
        pin: String? = "482910",
        generation: Int64 = 1,
        expiresAt: Int64 = 9_999_999_999_000
    ) -> PairingSessionViewModel {
        PairingSessionViewModel(
            sessionId: id,
            role: role,
            peerDisplayName: "Pixel 9",
            peerAppInstanceId: "peer-\(id)",
            peerKeyFingerprintDisplay: "AB12-CD34",
            pin: pin,
            pinExpiresAt: expiresAt,
            tokenGeneration: generation,
            state: state,
            createdAt: 100
        )
    }

    func testPairingTokenCardLogicFiltersSessionsAndComputesCountdown() {
        let sessions = [
            makeTestPairingSession(id: "init-1", role: .initiator, state: .pinAvailable),
            makeTestPairingSession(id: "acc-pin", role: .acceptor, state: .pinAvailable),
            makeTestPairingSession(id: "acc-expired", role: .acceptor, state: .expired, pin: nil),
            makeTestPairingSession(id: "acc-failed", role: .acceptor, state: .failed, pin: nil),
            makeTestPairingSession(id: "acc-rejected", role: .acceptor, state: .rejected, pin: nil),
            makeTestPairingSession(id: "acc-trusted", role: .acceptor, state: .trusted, pin: nil),
            makeTestPairingSession(id: "acc-cancelled", role: .acceptor, state: .cancelled, pin: nil),
        ]

        // Visible cards keep active, expired, and failed acceptor sessions; hide initiator,
        // rejected, trusted, and cancelled.
        let visibleIds = PairingTokenCardLogic.visibleTokenCardSessions(from: sessions).map(\.sessionId)
        XCTAssertEqual(visibleIds, ["acc-pin", "acc-expired", "acc-failed"])

        // Only trusted and cancelled auto-dismiss (rejected stays in the store for the peer).
        let selfDismissIds = PairingTokenCardLogic.selfDismissingSessionIds(from: sessions)
        XCTAssertEqual(selfDismissIds, ["acc-trusted", "acc-cancelled"])

        // Countdown rounds up so a still-valid PIN never renders 0 seconds, and clamps at 0.
        XCTAssertEqual(PairingTokenCardLogic.secondsUntil(expiresAt: 10_001, nowEpochMillis: 10_000), 1)
        XCTAssertEqual(PairingTokenCardLogic.secondsUntil(expiresAt: 40_000, nowEpochMillis: 10_000), 30)
        XCTAssertEqual(PairingTokenCardLogic.secondsUntil(expiresAt: 9_500, nowEpochMillis: 10_000), 0)
        XCTAssertEqual(PairingTokenCardLogic.pinProgress(secondsRemaining: 15), 0.5, accuracy: 0.0001)
        XCTAssertEqual(PairingTokenCardLogic.pinProgress(secondsRemaining: 45), 1.0, accuracy: 0.0001)
        XCTAssertEqual(PairingTokenCardLogic.pinProgress(secondsRemaining: 0), 0.0, accuracy: 0.0001)
    }

    @MainActor
    func testDevicesStoreWakesMainWindowAndAutoDismissesAcceptorSessions() async {
        let host = FakeAppHost()
        host.currentDevicesSnapshot = makeTestDevicesSnapshot(revision: 1, unverifiedDevice: nil)

        let store = DevicesStore()
        var wakeCount = 0
        store.onRequestShowMainWindow = {
            wakeCount += 1
        }
        store.attach(host: host)
        XCTAssertEqual(wakeCount, 0)

        // Remote `/sync/showPairingCode` bumps `showPairingCodeSeq` -> brings Main Window forward.
        host.lastDevicesListener?.onDevicesChanged(
            snapshot: makeTestDevicesSnapshot(
                revision: 2,
                unverifiedDevice: nil,
                showPairingCodeSeq: 1
            )
        )
        for _ in 0..<40 {
            if wakeCount >= 1 { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(wakeCount, 1)

        // Incoming acceptor session appears -> wakes once.
        let pinGen1 = makeTestPairingSession(id: "s1", role: .acceptor, state: .pinAvailable, pin: "111222", generation: 1)
        host.lastDevicesListener?.onDevicesChanged(
            snapshot: makeTestDevicesSnapshot(
                revision: 3,
                unverifiedDevice: nil,
                pairingSessions: [pinGen1],
                showPairingCodeSeq: 1
            )
        )
        for _ in 0..<40 {
            if wakeCount >= 2 { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(wakeCount, 2)

        // Rotating the PIN generation for the same session must NOT steal focus again.
        let pinGen2 = makeTestPairingSession(id: "s1", role: .acceptor, state: .pinAvailable, pin: "333444", generation: 2)
        host.lastDevicesListener?.onDevicesChanged(
            snapshot: makeTestDevicesSnapshot(
                revision: 4,
                unverifiedDevice: nil,
                pairingSessions: [pinGen2],
                showPairingCodeSeq: 1
            )
        )
        try? await Task.sleep(nanoseconds: 100_000_000)
        XCTAssertEqual(wakeCount, 2)

        // Transitioning to TRUSTED auto-dismisses `s1`; REJECTED (`s2`) must NOT be dismissed.
        let trusted = makeTestPairingSession(id: "s1", role: .acceptor, state: .trusted, pin: nil)
        let rejected = makeTestPairingSession(id: "s2", role: .acceptor, state: .rejected, pin: nil)
        host.lastDevicesListener?.onDevicesChanged(
            snapshot: makeTestDevicesSnapshot(
                revision: 5,
                unverifiedDevice: nil,
                pairingSessions: [trusted, rejected],
                showPairingCodeSeq: 1
            )
        )
        for _ in 0..<40 {
            if host.dismissedPairingSessions.contains("s1") { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(host.dismissedPairingSessions, ["s1"])
        XCTAssertFalse(host.dismissedPairingSessions.contains("s2"))

        // Explicit reject forwards to the host.
        let didReject = await store.pairingV3Reject(sessionId: "s3")
        XCTAssertTrue(didReject)
        XCTAssertEqual(host.rejectedPairingSessions, ["s3"])

        store.detach()
    }

    @MainActor
    func testTokenPopupOverlayRendersAcceptorCardAndPairingCodePageManagesWindow() async {
        let host = FakeAppHost()
        let activeAcceptor = makeTestPairingSession(
            id: "acc-1",
            role: .acceptor,
            state: .pinAvailable,
            pin: "654321",
            expiresAt: Int64(Date().timeIntervalSince1970 * 1000.0) + 25_000
        )
        host.currentDevicesSnapshot = makeTestDevicesSnapshot(
            revision: 1,
            unverifiedDevice: nil,
            pairingSessions: [activeAcceptor]
        )

        let store = DevicesStore()
        store.attach(host: host)
        let localeStore = LocaleStore()
        let settingsStore = SettingsStore()

        // Verify TokenPopupOverlay mounts and lays out cleanly at Kotlin's 320pt width.
        let overlayWindow = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 600, height: 700),
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        let overlayHost = NSHostingView(
            rootView: TokenPopupOverlay(localeStore: localeStore, devicesStore: store)
                .frame(width: 600, height: 700)
        )
        overlayHost.frame = NSRect(x: 0, y: 0, width: 600, height: 700)
        overlayWindow.contentView = overlayHost
        overlayWindow.orderFrontRegardless()
        overlayWindow.layoutIfNeeded()
        overlayHost.layoutSubtreeIfNeeded()
        XCTAssertEqual(TokenViewMetrics.cardWidth, 320)
        overlayWindow.orderOut(nil)
        overlayWindow.contentView = nil

        // Verify PairingCodePageView opens the local acceptance window on appear and closes on disappear.
        let pageWindow = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 440, height: 636),
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        let pageHost = NSHostingView(
            rootView: PairingCodePageView(
                localeStore: localeStore,
                settingsStore: settingsStore,
                devicesStore: store
            )
            .frame(width: 440, height: 636)
        )
        pageHost.frame = NSRect(x: 0, y: 0, width: 440, height: 636)
        pageWindow.contentView = pageHost
        pageWindow.orderFrontRegardless()
        pageWindow.layoutIfNeeded()
        pageHost.layoutSubtreeIfNeeded()

        for _ in 0..<40 {
            if host.acceptanceWindowEvents.contains("open") { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(host.acceptanceWindowEvents, ["open"])

        pageWindow.orderOut(nil)
        pageWindow.contentView = nil
        for _ in 0..<40 {
            if host.acceptanceWindowEvents.contains("close") { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(host.acceptanceWindowEvents, ["open", "close"])

        store.detach()
    }

    @MainActor
    func testMainWindowCloseClosesPairingAcceptanceWindowAndReopenRestoresIt() async {
        let host = FakeAppHost()
        let localeStore = LocaleStore()
        let settingsStore = SettingsStore()
        let devicesStore = DevicesStore()
        devicesStore.attach(host: host)
        let controller = MainWindowController(
            localeStore: localeStore,
            settingsStore: settingsStore,
            devicesStore: devicesStore
        )
        defer {
            controller.hide()
            devicesStore.detach()
        }

        controller.show(route: .pairingCode)
        XCTAssertTrue(controller.isVisible)

        for _ in 0..<40 {
            if host.acceptanceWindowEvents.count >= 1 { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(host.acceptanceWindowEvents, ["open"])

        // Trigger the real AppKit close button path (`performClose` -> `windowShouldClose` -> `hide`).
        let mainWindow = NSApp.windows.first { $0.delegate === controller }
        XCTAssertNotNil(mainWindow)
        mainWindow?.performClose(nil)
        XCTAssertFalse(controller.isVisible)

        for _ in 0..<40 {
            if host.acceptanceWindowEvents.count >= 2 { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(host.acceptanceWindowEvents, ["open", "close"])

        // Re-showing the Main Window while still on `.pairingCode` re-opens the acceptance window.
        controller.show()
        XCTAssertTrue(controller.isVisible)
        for _ in 0..<40 {
            if host.acceptanceWindowEvents.count >= 3 { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(host.acceptanceWindowEvents, ["open", "close", "open"])

        // Hiding again closes cleanly.
        controller.hide()
        for _ in 0..<40 {
            if host.acceptanceWindowEvents.count >= 4 { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(host.acceptanceWindowEvents, ["open", "close", "open", "close"])
    }

    @MainActor
    func testPairingRouteRapidReentrySerializesCloseBeforeReopen() async {
        let host = FakeAppHost()
        let localeStore = LocaleStore()
        let settingsStore = SettingsStore()
        let devicesStore = DevicesStore()
        devicesStore.attach(host: host)
        let controller = MainWindowController(
            localeStore: localeStore,
            settingsStore: settingsStore,
            devicesStore: devicesStore
        )
        defer {
            controller.hide()
            devicesStore.detach()
        }

        controller.show(route: .pairingCode)
        let mainWindow = NSApp.windows.first { $0.delegate === controller }
        mainWindow?.layoutIfNeeded()

        for _ in 0..<40 {
            if host.acceptanceWindowEvents.count >= 1 { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(host.acceptanceWindowEvents, ["open"])

        // Delay the upcoming `close` from leaving `.pairingCode` while we immediately re-enter.
        let closeEntered = LockedBox(false)
        let allowCloseFinish = DispatchSemaphore(value: 0)
        host.onCloseAcceptanceWindow = {
            let alreadyEntered = closeEntered.withLock { flag -> Bool in
                let prev = flag
                flag = true
                return prev
            }
            if !alreadyEntered {
                _ = allowCloseFinish.wait(timeout: .now() + 5)
            }
        }

        controller.router.navigateAndClearStack(to: .devices)
        mainWindow?.layoutIfNeeded()
        for _ in 0..<80 {
            if closeEntered.withLock({ $0 }) { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertTrue(closeEntered.withLock { $0 })

        // Re-enter `.pairingCode` before the previous `close` finishes.
        controller.router.navigateAndClearStack(to: .pairingCode)
        mainWindow?.layoutIfNeeded()
        try? await Task.sleep(nanoseconds: 50_000_000)

        // While `close` is still in flight, the new `open` must wait rather than run out of order.
        XCTAssertEqual(host.acceptanceWindowEvents, ["open"])

        allowCloseFinish.signal()
        for _ in 0..<80 {
            if host.acceptanceWindowEvents.count >= 3 { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(host.acceptanceWindowEvents, ["open", "close", "open"])
    }

    @MainActor
    func testRemoteWakeDoesNotOpenLocalPairingAcceptanceUntilUserReenters() async {
        let host = FakeAppHost()
        host.currentDevicesSnapshot = makeTestDevicesSnapshot(revision: 1, unverifiedDevice: nil)
        let localeStore = LocaleStore()
        let settingsStore = SettingsStore()
        let devicesStore = DevicesStore()
        let controller = MainWindowController(
            localeStore: localeStore,
            settingsStore: settingsStore,
            devicesStore: devicesStore
        )
        devicesStore.onRequestShowMainWindow = { [weak controller] in
            controller?.show(trigger: .system)
        }
        devicesStore.attach(host: host)
        defer {
            controller.hide()
            devicesStore.detach()
        }

        // User visits Pairing Code page and then closes the Main Window.
        controller.show(route: .pairingCode)
        for _ in 0..<40 {
            if host.acceptanceWindowEvents.count >= 1 { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(host.acceptanceWindowEvents, ["open"])

        let mainWindow = NSApp.windows.first { $0.delegate === controller }
        mainWindow?.performClose(nil)
        XCTAssertFalse(controller.isVisible)
        for _ in 0..<40 {
            if host.acceptanceWindowEvents.count >= 2 { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(host.acceptanceWindowEvents, ["open", "close"])

        // Remote `/sync/showPairingCode` wakes the Main Window via `.system`.
        let incoming = makeTestPairingSession(id: "remote-1", role: .acceptor, state: .pinAvailable, pin: "998877")
        host.lastDevicesListener?.onDevicesChanged(
            snapshot: makeTestDevicesSnapshot(
                revision: 2,
                unverifiedDevice: nil,
                pairingSessions: [incoming],
                showPairingCodeSeq: 1
            )
        )
        for _ in 0..<40 {
            if controller.isVisible { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertTrue(controller.isVisible)
        mainWindow?.layoutIfNeeded()
        try? await Task.sleep(nanoseconds: 150_000_000)

        // Remote wake must NOT call `pairingV3OpenAcceptanceWindow` (`WindowOpenSource::Local`).
        XCTAssertEqual(host.acceptanceWindowEvents, ["open", "close"])

        // Leaving and re-entering `.pairingCode` as a local navigation restores local acceptance.
        controller.router.navigateAndClearStack(to: .devices)
        mainWindow?.layoutIfNeeded()
        try? await Task.sleep(nanoseconds: 50_000_000)
        controller.router.navigateAndClearStack(to: .pairingCode)
        mainWindow?.layoutIfNeeded()
        for _ in 0..<40 {
            if host.acceptanceWindowEvents.count >= 3 { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(host.acceptanceWindowEvents, ["open", "close", "open"])
    }

    @MainActor
    func testVisiblePairingCodePageActivatesAcceptanceWindowAfterLateHostAttach() async {
        let host = FakeAppHost()
        let localeStore = LocaleStore()
        let settingsStore = SettingsStore()
        let devicesStore = DevicesStore()
        let controller = MainWindowController(
            localeStore: localeStore,
            settingsStore: settingsStore,
            devicesStore: devicesStore
        )
        defer {
            controller.hide()
            devicesStore.detach()
        }

        // Open Pairing Code page before the Rust host finishes attaching (startup race).
        controller.show(route: .pairingCode)
        let mainWindow = NSApp.windows.first { $0.delegate === controller }
        mainWindow?.layoutIfNeeded()
        XCTAssertTrue(host.acceptanceWindowEvents.isEmpty)

        // Once the host attaches, the already-visible Pairing Code page must open immediately.
        devicesStore.attach(host: host)
        for _ in 0..<40 {
            if host.acceptanceWindowEvents.count >= 1 { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(host.acceptanceWindowEvents, ["open"])

        // Hiding closes the window that was activated on late attach.
        controller.hide()
        for _ in 0..<40 {
            if host.acceptanceWindowEvents.count >= 2 { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(host.acceptanceWindowEvents, ["open", "close"])
    }

    @MainActor
    func testSystemWakeFromMinimizedPairingPageKeepsAcceptanceOpen() async {
        let host = FakeAppHost()
        host.currentDevicesSnapshot = makeTestDevicesSnapshot(revision: 1, unverifiedDevice: nil)
        let localeStore = LocaleStore()
        let settingsStore = SettingsStore()
        let devicesStore = DevicesStore()
        let controller = MainWindowController(
            localeStore: localeStore,
            settingsStore: settingsStore,
            devicesStore: devicesStore
        )
        devicesStore.onRequestShowMainWindow = { [weak controller] in
            controller?.show(trigger: .system)
        }
        devicesStore.attach(host: host)
        defer {
            controller.hide()
            devicesStore.detach()
        }

        controller.show(route: .pairingCode)
        for _ in 0..<40 {
            if host.acceptanceWindowEvents.count >= 1 { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(host.acceptanceWindowEvents, ["open"])

        let mainWindow = NSApp.windows.first { $0.delegate === controller }
        XCTAssertNotNil(mainWindow)
        mainWindow?.miniaturize(nil)
        for _ in 0..<40 {
            if mainWindow?.isMiniaturized == true || !controller.isVisible { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertFalse(controller.isVisible)

        // Remote `/sync/showPairingCode` wakes the minimized window via `.system`.
        let incoming = makeTestPairingSession(id: "remote-min-1", role: .acceptor, state: .pinAvailable, pin: "112233")
        host.lastDevicesListener?.onDevicesChanged(
            snapshot: makeTestDevicesSnapshot(
                revision: 2,
                unverifiedDevice: nil,
                pairingSessions: [incoming],
                showPairingCodeSeq: 1
            )
        )
        for _ in 0..<40 {
            if controller.isVisible { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertTrue(controller.isVisible)
        try? await Task.sleep(nanoseconds: 150_000_000)

        // Restoring from minimize must neither close the shared acceptance window nor emit a duplicate open.
        XCTAssertEqual(host.acceptanceWindowEvents, ["open"])

        // Explicit hide still closes the acceptance window cleanly.
        controller.hide()
        for _ in 0..<40 {
            if host.acceptanceWindowEvents.count >= 2 { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(host.acceptanceWindowEvents, ["open", "close"])
    }

    @MainActor
    func testMultiTokenCardOverlayDoesNotInterceptClickBelowCards() async {
        let host = FakeAppHost()
        let expiresAt = Int64(Date().timeIntervalSince1970 * 1000.0) + 25_000
        let first = makeTestPairingSession(id: "multi-1", role: .acceptor, state: .pinAvailable, pin: "123456", expiresAt: expiresAt)
        let second = makeTestPairingSession(id: "multi-2", role: .acceptor, state: .pinAvailable, pin: "654321", expiresAt: expiresAt)
        host.currentDevicesSnapshot = makeTestDevicesSnapshot(
            revision: 1,
            unverifiedDevice: nil,
            pairingSessions: [first, second]
        )

        let store = DevicesStore()
        store.attach(host: host)
        let localeStore = LocaleStore()

        let tapped = LockedBox(false)
        let rootView = ZStack {
            VStack {
                Spacer()
                Button("Bottom Target") {
                    tapped.withLock { $0 = true }
                }
                .frame(width: 240, height: 48)
                .padding(.bottom, 24)
            }
            .frame(width: 600, height: 700)

            TokenPopupOverlay(localeStore: localeStore, devicesStore: store)
        }
        .frame(width: 600, height: 700)

        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 600, height: 700),
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        let hostingView = NSHostingView(rootView: rootView)
        hostingView.frame = NSRect(x: 0, y: 0, width: 600, height: 700)
        window.contentView = hostingView
        window.orderFrontRegardless()
        defer {
            window.orderOut(nil)
            window.contentView = nil
            store.detach()
        }

        // Allow SwiftUI's preference pass to measure the 2-card content height and shrink the viewport.
        for _ in 0..<6 {
            window.layoutIfNeeded()
            hostingView.layoutSubtreeIfNeeded()
            try? await Task.sleep(nanoseconds: 25_000_000)
        }

        // Click the bottom button centered horizontally inside the scroll viewport width (y=48 in AppKit coords).
        clickWindowPoint(CGPoint(x: 300, y: 48), in: window)
        for _ in 0..<20 {
            if tapped.withLock({ $0 }) { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertTrue(tapped.withLock { $0 }, "Click below two visible token cards must reach underlying controls")
    }

    func testPairingCodeMetricsAndQRCodeRendererMatchKotlin() {
        // Kotlin: `(maxWidth * 0.65f).coerceIn(120.dp, 320.dp)`
        XCTAssertEqual(PairingCodeMetrics.qrDisplaySize(forAvailableWidth: 100), 120, accuracy: 0.001)
        XCTAssertEqual(PairingCodeMetrics.qrDisplaySize(forAvailableWidth: 408), 265.2, accuracy: 0.001)
        XCTAssertEqual(PairingCodeMetrics.qrDisplaySize(forAvailableWidth: 600), 320, accuracy: 0.001)

        // Countdown helper
        XCTAssertEqual(PairingCodeMetrics.qrSecondsRemaining(expiresAt: 0, nowEpochMillis: 10_000), 30)
        XCTAssertEqual(PairingCodeMetrics.qrSecondsRemaining(expiresAt: 32_000, nowEpochMillis: 10_000), 22)
        XCTAssertEqual(PairingCodeMetrics.qrSecondsRemaining(expiresAt: 10_100, nowEpochMillis: 10_000), 1)
        XCTAssertEqual(PairingCodeMetrics.qrSecondsRemaining(expiresAt: 9_000, nowEpochMillis: 10_000), 0)
        XCTAssertEqual(PairingCodeMetrics.qrSecondsRemaining(expiresAt: 90_000, nowEpochMillis: 10_000), 30)

        // QR Renderer
        XCTAssertNil(PairingQRCodeRenderer.render(payload: ""))
        guard let image = PairingQRCodeRenderer.render(payload: "CrossPaste-QR-Test-Payload-123456"),
              let cgImage = image.cgImage(forProposedRect: nil, context: nil, hints: nil)
        else {
            XCTFail("Expected rendered 512x512 QR code CGImage")
            return
        }
        XCTAssertEqual(cgImage.width, PairingCodeMetrics.qrBitmapSize)
        XCTAssertEqual(cgImage.height, PairingCodeMetrics.qrBitmapSize)

        // Verify corner quiet zone is pure white and interior contains dark QR modules.
        let bitmap = NSBitmapImageRep(cgImage: cgImage)
        let corner = bitmap.colorAt(x: 2, y: 2)?.usingColorSpace(.deviceRGB)
        XCTAssertEqual(Double(corner?.redComponent ?? 0), 1.0, accuracy: 0.01)
        XCTAssertEqual(Double(corner?.greenComponent ?? 0), 1.0, accuracy: 0.01)
        XCTAssertEqual(Double(corner?.blueComponent ?? 0), 1.0, accuracy: 0.01)

        var sawDarkPixel = false
        for y in stride(from: 64, to: 448, by: 4) {
            for x in stride(from: 64, to: 448, by: 4) {
                if let c = bitmap.colorAt(x: x, y: y)?.usingColorSpace(.deviceRGB),
                   c.redComponent < 0.1, c.greenComponent < 0.1, c.blueComponent < 0.1
                {
                    sawDarkPixel = true
                    break
                }
            }
            if sawDarkPixel { break }
        }
        XCTAssertTrue(sawDarkPixel, "Rendered QR bitmap must contain dark modules")
    }

    @MainActor
    func testPairingCodePageStartsAndStopsQrRefreshAcrossVisibilityAndLateAttach() async {
        let host = FakeAppHost()
        let localeStore = LocaleStore()
        let settingsStore = SettingsStore()
        let store = DevicesStore(
            initialSnapshot: makeTestDevicesSnapshot(
                revision: 1,
                unverifiedDevice: nil,
                qrCodePayload: "dGVzdC1xci1wYXlsb2Fk",
                qrCodeExpiresAt: Int64((Date().timeIntervalSince1970 + 22) * 1000)
            )
        )

        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 440, height: 636),
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        let hostingView = NSHostingView(
            rootView: PairingCodePageView(
                localeStore: localeStore,
                settingsStore: settingsStore,
                devicesStore: store,
                isWindowVisible: true,
                allowLocalPairingAcceptance: true
            )
            .frame(width: 440, height: 636)
        )
        hostingView.frame = NSRect(x: 0, y: 0, width: 440, height: 636)
        window.contentView = hostingView
        window.orderFrontRegardless()
        window.layoutIfNeeded()
        hostingView.layoutSubtreeIfNeeded()

        // Attach after page already appeared -> desired QR active state must be applied.
        store.attach(host: host)
        for _ in 0..<40 {
            if host.qrEvents.contains("start") { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(host.qrEvents, ["start"])

        window.orderOut(nil)
        window.contentView = nil
        for _ in 0..<40 {
            if host.qrEvents.contains("stop") { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(host.qrEvents, ["start", "stop"])

        store.detach()
    }

    @MainActor
    func testMiniaturizingAndDeminiaturizingMainWindowPausesAndResumesPairingQr() async {
        let host = FakeAppHost()
        let localeStore = LocaleStore()
        let settingsStore = SettingsStore()
        let devicesStore = DevicesStore()
        let controller = MainWindowController(
            localeStore: localeStore,
            settingsStore: settingsStore,
            devicesStore: devicesStore
        )
        devicesStore.attach(host: host)
        defer {
            controller.hide()
            devicesStore.detach()
        }

        controller.show(route: .pairingCode)
        for _ in 0..<40 {
            if host.qrEvents.count >= 1 { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(host.qrEvents, ["start"])

        let mainWindow = NSApp.windows.first { $0.delegate === controller }
        XCTAssertNotNil(mainWindow)
        mainWindow?.miniaturize(nil)
        for _ in 0..<40 {
            if mainWindow?.isMiniaturized == true && host.qrEvents.count >= 2 { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(host.qrEvents, ["start", "stop"])

        // Deminiaturizing while still on `.pairingCode` resumes QR rotation.
        mainWindow?.deminiaturize(nil)
        for _ in 0..<40 {
            if mainWindow?.isMiniaturized == false && host.qrEvents.count >= 3 { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(host.qrEvents, ["start", "stop", "start"])

        // Switching away while minimized must NOT resume QR rotation on deminiaturize.
        mainWindow?.miniaturize(nil)
        for _ in 0..<40 {
            if mainWindow?.isMiniaturized == true && host.qrEvents.count >= 4 { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(host.qrEvents, ["start", "stop", "start", "stop"])

        controller.router.navigateAndClearStack(to: .devices)
        mainWindow?.deminiaturize(nil)
        for _ in 0..<40 {
            if mainWindow?.isMiniaturized == false { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        try? await Task.sleep(nanoseconds: 100_000_000)
        XCTAssertEqual(host.qrEvents, ["start", "stop", "start", "stop"])
    }

    func testAppIconLoaderLoadsFullColorMacAppIcon() throws {
        let icon = try XCTUnwrap(AppIconLoader.loadAppIcon())
        XCTAssertTrue(icon.isValid)
        XCTAssertFalse(icon.isTemplate)
        XCTAssertGreaterThan(icon.size.width, 0)
        XCTAssertGreaterThan(icon.size.height, 0)
    }

    @MainActor
    func testTagChipInteractionSingleClickDoubleClickLongPressDragAndContextMenu() async throws {
        let panel = CrossPastePanel(contentRect: NSRect(x: 0, y: 0, width: 240, height: 80))
        let view = TagChipInteractionNSView(frame: NSRect(x: 20, y: 20, width: 100, height: 32))
        view.minimumPressDuration = 0.06
        view.selectedColor = 0xFFFF_9500
        view.renameTitle = "Rename"
        view.deleteTitle = "Delete"
        panel.contentView?.addSubview(view)
        panel.orderFrontRegardless()
        defer { panel.orderOut(nil) }

        var tapCount = 0
        var doubleTapCount = 0
        var dragStarts: [CGFloat] = []
        var dragDeltas: [CGFloat] = []
        var dragEndCount = 0

        view.onTap = { tapCount += 1 }
        view.onDoubleTap = { doubleTapCount += 1 }
        view.onDragChanged = { delta, isStart in
            if isStart {
                dragStarts.append(delta)
            } else {
                dragDeltas.append(delta)
            }
        }
        view.onDragEnded = { dragEndCount += 1 }

        func sendMouseEvent(
            _ type: NSEvent.EventType,
            at location: NSPoint,
            clickCount: Int = 1,
            modifierFlags: NSEvent.ModifierFlags = [],
            timestamp: TimeInterval
        ) throws {
            let event = try XCTUnwrap(
                NSEvent.mouseEvent(
                    with: type,
                    location: location,
                    modifierFlags: modifierFlags,
                    timestamp: timestamp,
                    windowNumber: panel.windowNumber,
                    context: nil,
                    eventNumber: 0,
                    clickCount: clickCount,
                    pressure: 1
                )
            )
            panel.sendEvent(event)
        }

        func wait(for seconds: TimeInterval) async throws {
            try await Task.sleep(nanoseconds: UInt64(seconds * 1_000_000_000))
        }

        let inside = NSPoint(x: 60, y: 36)
        let outside = NSPoint(x: 200, y: 36)
        let waitAfterClick = NSEvent.doubleClickInterval + 0.1

        // 1) Single click triggers onTap once after AppKit's native double-click interval.
        var t = ProcessInfo.processInfo.systemUptime
        try sendMouseEvent(.leftMouseDown, at: inside, clickCount: 1, timestamp: t)
        try sendMouseEvent(.leftMouseUp, at: inside, clickCount: 1, timestamp: t + 0.01)
        try await wait(for: waitAfterClick)
        XCTAssertEqual(tapCount, 1)
        XCTAssertEqual(doubleTapCount, 0)

        // 2) Double click triggers onDoubleTap without firing onTap.
        t = ProcessInfo.processInfo.systemUptime
        try sendMouseEvent(.leftMouseDown, at: inside, clickCount: 1, timestamp: t)
        try sendMouseEvent(.leftMouseUp, at: inside, clickCount: 1, timestamp: t + 0.01)
        try sendMouseEvent(.leftMouseDown, at: inside, clickCount: 2, timestamp: t + 0.04)
        try sendMouseEvent(.leftMouseUp, at: inside, clickCount: 2, timestamp: t + 0.05)
        try await wait(for: waitAfterClick)
        XCTAssertEqual(tapCount, 1)
        XCTAssertEqual(doubleTapCount, 1)

        // 3) Long press (>= minimumPressDuration) with movement during the wait applies the
        // accumulated drift immediately on `.began` and reports only the incremental delta next.
        t = ProcessInfo.processInfo.systemUptime
        try sendMouseEvent(.leftMouseDown, at: inside, clickCount: 1, timestamp: t)
        try sendMouseEvent(.leftMouseDragged, at: NSPoint(x: 135, y: 36), clickCount: 1, timestamp: t + 0.02)
        try await wait(for: 0.1)
        XCTAssertEqual(dragStarts.count, 1)
        XCTAssertEqual(dragStarts[0], 75, accuracy: 0.5)
        XCTAssertTrue(dragDeltas.isEmpty)
        try sendMouseEvent(.leftMouseDragged, at: NSPoint(x: 136, y: 36), clickCount: 1, timestamp: t + 0.12)
        try sendMouseEvent(.leftMouseUp, at: NSPoint(x: 136, y: 36), clickCount: 1, timestamp: t + 0.13)
        try await wait(for: waitAfterClick)
        XCTAssertEqual(dragDeltas.count, 1)
        XCTAssertEqual(dragDeltas[0], 1, accuracy: 0.5)
        XCTAssertEqual(dragEndCount, 1)
        XCTAssertEqual(tapCount, 1)
        XCTAssertEqual(doubleTapCount, 1)

        // 4) Single click followed immediately (within double-click interval) by a long-press drag
        // starts drag reorder and must NOT misfire double-click rename.
        t = ProcessInfo.processInfo.systemUptime
        try sendMouseEvent(.leftMouseDown, at: inside, clickCount: 1, timestamp: t)
        try sendMouseEvent(.leftMouseUp, at: inside, clickCount: 1, timestamp: t + 0.01)
        try await wait(for: 0.04)
        try sendMouseEvent(.leftMouseDown, at: inside, clickCount: 2, timestamp: t + 0.05)
        try await wait(for: 0.1)
        try sendMouseEvent(.leftMouseDragged, at: NSPoint(x: 84, y: 36), clickCount: 2, timestamp: t + 0.16)
        try sendMouseEvent(.leftMouseUp, at: NSPoint(x: 84, y: 36), clickCount: 2, timestamp: t + 0.17)
        try await wait(for: waitAfterClick)
        XCTAssertEqual(dragStarts.count, 2)
        XCTAssertEqual(dragEndCount, 2)
        XCTAssertEqual(doubleTapCount, 1)

        // 5) Press inside and release outside does not trigger tap or double-tap.
        let tapsBeforeOutside = tapCount
        t = ProcessInfo.processInfo.systemUptime
        try sendMouseEvent(.leftMouseDown, at: inside, clickCount: 1, timestamp: t)
        try sendMouseEvent(.leftMouseUp, at: outside, clickCount: 1, timestamp: t + 0.01)
        try await wait(for: waitAfterClick)
        XCTAssertEqual(tapCount, tapsBeforeOutside)
        XCTAssertEqual(doubleTapCount, 1)

        // 6) Right-click context menu contains Rename, color palette view, separator, and Delete.
        let rightDown = try XCTUnwrap(
            NSEvent.mouseEvent(
                with: .rightMouseDown,
                location: inside,
                modifierFlags: [],
                timestamp: ProcessInfo.processInfo.systemUptime,
                windowNumber: panel.windowNumber,
                context: nil,
                eventNumber: 0,
                clickCount: 1,
                pressure: 1
            )
        )
        let menu = try XCTUnwrap(view.menu(for: rightDown))
        XCTAssertEqual(menu.items.count, 4)
        XCTAssertEqual(menu.items[0].title, "Rename")
        XCTAssertNotNil(menu.items[1].view)
        XCTAssertTrue(menu.items[2].isSeparatorItem)
        XCTAssertEqual(menu.items[3].title, "Delete")
    }

    @MainActor
    func testHistoryPanelTagChipClickFiltersHistoryByTag() async throws {
        func findTagInteractionViews(in view: NSView) -> [TagChipInteractionNSView] {
            var found: [TagChipInteractionNSView] = []
            if let tagView = view as? TagChipInteractionNSView {
                found.append(tagView)
            }
            for subview in view.subviews {
                found.append(contentsOf: findTagInteractionViews(in: subview))
            }
            return found
        }

        let host = FakeAppHost()
        let tag = PasteTagViewModel(id: 7, name: "Work", color: 0xFFFF_9500, sortOrder: 1)
        host.tagsValue = [tag]
        let store = HistoryStore()
        store.activateSubscription(host: host)
        defer { store.deactivateSubscription() }

        for _ in 0..<40 {
            if store.tags.count == 1, host.activeSubscriptionHandle != nil { break }
            try await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(store.tags, [tag])

        let panel = CrossPastePanel(contentRect: NSRect(x: 0, y: 0, width: 1200, height: 332))
        let hostingView = NSHostingView(
            rootView: HistoryPanelView(
                store: store,
                focusToken: 1,
                onSelectPaste: { _, _ in },
                onClose: {}
            )
        )
        hostingView.frame = NSRect(x: 0, y: 0, width: 1200, height: 332)
        panel.installHostedView(hostingView)
        panel.orderFrontRegardless()
        defer { panel.orderOut(nil) }
        panel.layoutIfNeeded()
        hostingView.layoutSubtreeIfNeeded()

        var tagViews = findTagInteractionViews(in: hostingView)
        for _ in 0..<20 where tagViews.isEmpty {
            try await Task.sleep(nanoseconds: 25_000_000)
            hostingView.layoutSubtreeIfNeeded()
            tagViews = findTagInteractionViews(in: hostingView)
        }
        let chipView = try XCTUnwrap(tagViews.first)

        let centerInWindow = chipView.convert(
            NSPoint(x: chipView.bounds.midX, y: chipView.bounds.midY),
            to: nil
        )
        let now = ProcessInfo.processInfo.systemUptime
        let down = try XCTUnwrap(
            NSEvent.mouseEvent(
                with: .leftMouseDown,
                location: centerInWindow,
                modifierFlags: [],
                timestamp: now,
                windowNumber: panel.windowNumber,
                context: nil,
                eventNumber: 0,
                clickCount: 1,
                pressure: 1
            )
        )
        let up = try XCTUnwrap(
            NSEvent.mouseEvent(
                with: .leftMouseUp,
                location: centerInWindow,
                modifierFlags: [],
                timestamp: now + 0.01,
                windowNumber: panel.windowNumber,
                context: nil,
                eventNumber: 0,
                clickCount: 1,
                pressure: 1
            )
        )

        panel.sendEvent(down)
        panel.sendEvent(up)
        try await Task.sleep(nanoseconds: UInt64((NSEvent.doubleClickInterval + 0.1) * 1_000_000_000))

        for _ in 0..<40 {
            if store.selectedTagId == 7, host.activeSubscriptionHandle?.queries.last?.tagId == 7 { break }
            try await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(store.selectedTagId, 7)
        XCTAssertEqual(host.activeSubscriptionHandle?.queries.last?.tagId, 7)
    }

    @MainActor
    func testPasteCardContextMenuTagSubmenuRendersColoredNonTemplateDots() throws {
        let orangeColor: Int64 = 0xFFFF_9500
        let blueColor: Int64 = 0xFF00_7AFF
        let dot = PasteCardRowView.tagMenuDotImage(forTagColor: orangeColor)
        XCTAssertFalse(dot.isTemplate)
        XCTAssertEqual(dot.size, NSSize(width: 14, height: 14))

        func centerRGB(of image: NSImage) throws -> (r: CGFloat, g: CGFloat, b: CGFloat, a: CGFloat) {
            let cgImage = try XCTUnwrap(image.cgImage(forProposedRect: nil, context: nil, hints: nil))
            let width = cgImage.width
            let height = cgImage.height
            var pixels = [UInt8](repeating: 0, count: width * height * 4)
            let srgb = try XCTUnwrap(CGColorSpace(name: CGColorSpace.sRGB))
            let ctx = try XCTUnwrap(
                CGContext(
                    data: &pixels,
                    width: width,
                    height: height,
                    bitsPerComponent: 8,
                    bytesPerRow: width * 4,
                    space: srgb,
                    bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
                )
            )
            ctx.draw(cgImage, in: CGRect(x: 0, y: 0, width: width, height: height))
            let offset = ((height / 2) * width + (width / 2)) * 4
            return (
                CGFloat(pixels[offset]) / 255.0,
                CGFloat(pixels[offset + 1]) / 255.0,
                CGFloat(pixels[offset + 2]) / 255.0,
                CGFloat(pixels[offset + 3]) / 255.0
            )
        }

        let dotRGB = try centerRGB(of: dot)
        XCTAssertEqual(dotRGB.r, 1.0, accuracy: 0.02)
        XCTAssertEqual(dotRGB.g, 0x95 / 255.0, accuracy: 0.02)
        XCTAssertEqual(dotRGB.b, 0.0, accuracy: 0.02)
        XCTAssertEqual(dotRGB.a, 1.0, accuracy: 0.02)

        let card = makeCard(id: 42, preview: "Hello")
        let tags = [
            PasteTagViewModel(id: 1, name: "OrangeTag", color: orangeColor, sortOrder: 1),
            PasteTagViewModel(id: 2, name: "BlueTag", color: blueColor, sortOrder: 2),
        ]
        let localeStore = LocaleStore()
        let metrics = SearchWindowMetrics(searchWindowHeight: SearchWindowMetrics.defaultHeight)

        let hostingView = NSHostingView(
            rootView: PasteCardRowView(
                card: card,
                index: 0,
                metrics: metrics,
                isSelected: true,
                showTop9: false,
                relativeTime: "Just now",
                tags: tags,
                pasteTagsState: .loaded([1]),
                localeStore: localeStore,
                onSelect: {},
                onDoubleTap: {},
                onCopy: {},
                onPaste: { _ in },
                onOpenDetail: {},
                onToggleTag: { _ in },
                onDelete: {}
            )
        )
        let frame = NSRect(x: 0, y: 0, width: metrics.cardSize, height: metrics.cardSize)
        hostingView.frame = frame
        let window = NSWindow(contentRect: frame, styleMask: [.borderless], backing: .buffered, defer: false)
        window.contentView = hostingView
        window.layoutIfNeeded()
        hostingView.layoutSubtreeIfNeeded()

        let center = NSPoint(x: frame.midX, y: frame.midY)
        let rightDown = try XCTUnwrap(
            NSEvent.mouseEvent(
                with: .rightMouseDown,
                location: center,
                modifierFlags: [],
                timestamp: 0,
                windowNumber: window.windowNumber,
                context: nil,
                eventNumber: 0,
                clickCount: 1,
                pressure: 1
            )
        )
        let hitView = try XCTUnwrap(hostingView.hitTest(center))
        var cursor: NSView? = hitView
        var resolvedMenu: NSMenu?
        while let current = cursor {
            if let menu = current.menu(for: rightDown) {
                resolvedMenu = menu
                break
            }
            cursor = current.superview
        }
        let contextMenu = try XCTUnwrap(resolvedMenu)
        let tagsMenuItem = try XCTUnwrap(
            contextMenu.items.first { $0.title == localeStore.t("tags") && $0.submenu != nil }
        )
        let submenu = try XCTUnwrap(tagsMenuItem.submenu)
        submenu.delegate?.menuNeedsUpdate?(submenu)

        XCTAssertEqual(submenu.items.count, 2)
        let orangeItem = submenu.items[0]
        XCTAssertEqual(orangeItem.title, "OrangeTag")
        XCTAssertEqual(orangeItem.state, .on)
        let orangeImage = try XCTUnwrap(orangeItem.image)
        XCTAssertFalse(orangeImage.isTemplate)
        let orangeRGB = try centerRGB(of: orangeImage)
        XCTAssertEqual(orangeRGB.r, 1.0, accuracy: 0.03)
        XCTAssertEqual(orangeRGB.g, 0x95 / 255.0, accuracy: 0.03)
        XCTAssertEqual(orangeRGB.b, 0.0, accuracy: 0.03)

        let blueItem = submenu.items[1]
        XCTAssertEqual(blueItem.title, "BlueTag")
        XCTAssertEqual(blueItem.state, .off)
        let blueImage = try XCTUnwrap(blueItem.image)
        XCTAssertFalse(blueImage.isTemplate)
        let blueRGB = try centerRGB(of: blueImage)
        XCTAssertEqual(blueRGB.r, 0.0, accuracy: 0.03)
        XCTAssertEqual(blueRGB.g, 0x7A / 255.0, accuracy: 0.03)
        XCTAssertEqual(blueRGB.b, 1.0, accuracy: 0.03)
    }

    func testTokenAutoConfirmGateConsumesOnlyOnceAndRespectsManualSubmission() {
        var gate = TokenAutoConfirmGate()
        XCTAssertFalse(gate.tryConsume(canAutoConfirm: false))
        XCTAssertFalse(gate.consumed)

        XCTAssertTrue(gate.tryConsume(canAutoConfirm: true))
        XCTAssertTrue(gate.consumed)

        XCTAssertFalse(gate.tryConsume(canAutoConfirm: false))
        XCTAssertFalse(gate.tryConsume(canAutoConfirm: true))

        var manualGate = TokenAutoConfirmGate()
        manualGate.markConsumed()
        XCTAssertTrue(manualGate.consumed)
        XCTAssertFalse(manualGate.tryConsume(canAutoConfirm: true))

        // Regression (#289): pasting "12-345" (6 raw chars, 5 digits) must sanitize before
        // checking completion so it neither submits an incomplete PIN nor consumes the gate.
        var pasteGate = TokenAutoConfirmGate()
        let pastedIncomplete = PairingTokenCardLogic.sanitizePinInput("12-345")
        XCTAssertEqual(pastedIncomplete, "12345")
        XCTAssertFalse(PairingTokenCardLogic.isCompleteAsciiPin(pastedIncomplete))
        XCTAssertFalse(pasteGate.tryConsume(canAutoConfirm: PairingTokenCardLogic.isCompleteAsciiPin(pastedIncomplete)))
        XCTAssertFalse(pasteGate.consumed)

        let fullWidthDigits = PairingTokenCardLogic.sanitizePinInput("１２３４５６")
        XCTAssertEqual(fullWidthDigits, "")
        XCTAssertFalse(PairingTokenCardLogic.isCompleteAsciiPin("１２３４５６"))

        let pastedComplete = PairingTokenCardLogic.sanitizePinInput("12-34 56")
        XCTAssertEqual(pastedComplete, "123456")
        XCTAssertTrue(PairingTokenCardLogic.isCompleteAsciiPin(pastedComplete))
        XCTAssertTrue(pasteGate.tryConsume(canAutoConfirm: PairingTokenCardLogic.isCompleteAsciiPin(pastedComplete)))
        XCTAssertTrue(pasteGate.consumed)
    }

    @MainActor
    func testDevicesStoreSerializesPerDevicePermissionMutationsInOrder() async {
        let host = FakeAppHost()
        let firstEntered = DispatchSemaphore(value: 0)
        let allowFirstFinish = DispatchSemaphore(value: 0)
        host.onUpdateDeviceAllowSend = { peerId, allowSend in
            if peerId == "peer-1" && allowSend == false {
                firstEntered.signal()
                _ = allowFirstFinish.wait(timeout: .now() + 2)
            }
        }

        let store = DevicesStore()
        store.attach(host: host)

        // Rapidly flip allowSend false -> true and allowReceive false -> true on the same device.
        store.updateAllowSend(appInstanceId: "peer-1", allowSend: false)
        store.updateAllowSend(appInstanceId: "peer-1", allowSend: true)
        store.updateAllowReceive(appInstanceId: "peer-1", allowReceive: false)
        store.updateAllowReceive(appInstanceId: "peer-1", allowReceive: true)

        XCTAssertEqual(firstEntered.wait(timeout: .now() + 2), .success)
        // Brief pause while first call is held: later calls for peer-1 must wait behind it.
        try? await Task.sleep(nanoseconds: 50_000_000)
        XCTAssertTrue(host.deviceMutationEvents.isEmpty)

        allowFirstFinish.signal()

        let deadline = Date().addingTimeInterval(2.0)
        while host.deviceMutationEvents.count < 4 && Date() < deadline {
            try? await Task.sleep(nanoseconds: 10_000_000)
        }
        XCTAssertEqual(
            host.deviceMutationEvents,
            [
                "send:peer-1:false",
                "send:peer-1:true",
                "recv:peer-1:false",
                "recv:peer-1:true",
            ]
        )
        store.detach()
    }

    func testRichTextCacheKeyChangesOnEqualLengthEditsAndProxyRejectsScopedIpv6() {
        let keyA = CrossPasteFFI.computeRichTextPreviewCacheKey(
            cardId: 42,
            sizeBytes: 12,
            html: "<p>AAAA</p>",
            rtf: nil
        )
        let keyB = CrossPasteFFI.computeRichTextPreviewCacheKey(
            cardId: 42,
            sizeBytes: 12,
            html: "<p>BBBB</p>",
            rtf: nil
        )
        XCTAssertNotEqual(keyA, keyB)

        // IPv6 scope IDs (`%...`) must be rejected centrally to align with `reqwest::Proxy`.
        XCTAssertNil(CrossPasteFFI.validateManualProxy(rawHost: "fe80::1%12", rawPort: "7890"))
        XCTAssertNil(CrossPasteFFI.validateManualProxy(rawHost: "[fe80::1%12]", rawPort: "7890"))
        XCTAssertNotNil(CrossPasteFFI.validateManualProxy(rawHost: "::1", rawPort: "1080"))
    }
}
