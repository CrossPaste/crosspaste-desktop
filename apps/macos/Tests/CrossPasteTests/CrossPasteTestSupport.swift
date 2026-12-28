import CrossPasteCore
import CrossPasteFFI
import Foundation

final class LockedBox<T>: @unchecked Sendable {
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

final class NoOpSubscriptionHandle: SubscriptionHandle, @unchecked Sendable {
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

final class NoOpDevicesSubscriptionHandle: DevicesSubscriptionHandle, @unchecked Sendable {
    init() {
        super.init(noHandle: .init())
    }

    required init(unsafeFromHandle handle: UInt64) {
        super.init(unsafeFromHandle: handle)
    }

    override func cancel() {}
}

final class FakeSubscriptionHandle: SubscriptionHandleProtocol, @unchecked Sendable {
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

final class FakeAppHost: AppHostProtocol, @unchecked Sendable {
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

    // MARK: - Account Test Hooks

    private var _accountSnapshot: AccountSnapshot = AccountStore.defaultSnapshot()
    private var _accountListener: AccountListener?
    private var _accountHandle: RecordingAccountSubscriptionHandle?
    private var _accountStartCalls: [String] = []
    private var _accountVerifyCalls: [(email: String, challengeId: String, code: String)] = []
    private var _accountCancelSignInCount = 0
    private var _accountRefreshCount = 0
    private var _accountResetPageCount = 0
    private var _accountRemoveDeviceIds: [String] = []
    private var _accountSignOutCount = 0
    private var _accountDeleteCount = 0
    private var _accountDismissRemovedCount = 0
    private var _accountDismissAlertCount = 0
    private var _accountCheckSessionCount = 0
    private var _ensureOriginalImageIds: [Int64] = []
    private var _accountSignInGeneration: UInt64 = 0
    private var _accountEventLog: [String] = []

    var accountStartHandler: (@Sendable (String) -> EmailCodeStartOutcome)?
    var accountVerifyHandler: (@Sendable (String, String, String) -> AccountActionOutcome)?
    var accountRemoveDeviceHandler: (@Sendable (String) -> AccountActionOutcome)?
    var accountDeleteHandler: (@Sendable () -> AccountActionOutcome)?
    var ensureOriginalImageHandler: (@Sendable (Int64) throws -> Bool)?

    var accountSnapshot: AccountSnapshot {
        get { lock.lock(); defer { lock.unlock() }; return _accountSnapshot }
        set { lock.lock(); _accountSnapshot = newValue; lock.unlock() }
    }

    var lastAccountHandle: RecordingAccountSubscriptionHandle? {
        lock.lock(); defer { lock.unlock() }; return _accountHandle
    }

    var accountStartCalls: [String] {
        lock.lock(); defer { lock.unlock() }; return _accountStartCalls
    }

    var accountVerifyCalls: [(email: String, challengeId: String, code: String)] {
        lock.lock(); defer { lock.unlock() }; return _accountVerifyCalls
    }

    var accountCancelSignInCount: Int {
        lock.lock(); defer { lock.unlock() }; return _accountCancelSignInCount
    }

    var accountRemoveDeviceIds: [String] {
        lock.lock(); defer { lock.unlock() }; return _accountRemoveDeviceIds
    }

    var accountSignOutCount: Int {
        lock.lock(); defer { lock.unlock() }; return _accountSignOutCount
    }

    var accountDeleteCount: Int {
        lock.lock(); defer { lock.unlock() }; return _accountDeleteCount
    }

    var accountDismissRemovedCount: Int {
        lock.lock(); defer { lock.unlock() }; return _accountDismissRemovedCount
    }

    var accountDismissAlertCount: Int {
        lock.lock(); defer { lock.unlock() }; return _accountDismissAlertCount
    }

    var ensureOriginalImageIds: [Int64] {
        lock.lock(); defer { lock.unlock() }; return _ensureOriginalImageIds
    }

    var accountCheckSessionCount: Int {
        lock.lock(); defer { lock.unlock() }; return _accountCheckSessionCount
    }

    var accountEventLog: [String] {
        lock.lock(); defer { lock.unlock() }; return _accountEventLog
    }

    func pushAccountSnapshot(_ next: AccountSnapshot) {
        lock.lock()
        _accountSnapshot = next
        let listener = _accountListener
        lock.unlock()
        listener?.onAccountChanged(snapshot: next)
    }

    func currentAccount() throws -> AccountSnapshot { accountSnapshot }

    func subscribeAccount(listener: AccountListener) throws -> AccountSubscriptionHandle {
        let handle = RecordingAccountSubscriptionHandle()
        lock.lock()
        _accountListener = listener
        _accountHandle = handle
        lock.unlock()
        return handle
    }

    func accountStartEmailCode(email: String) throws -> EmailCodeStartOutcome {
        lock.lock()
        _accountStartCalls.append(email)
        _accountEventLog.append("start:\(email)")
        let handler = accountStartHandler
        lock.unlock()
        return handler?(email)
            ?? EmailCodeStartOutcome(challengeId: "chg-1", retryAfterSeconds: 60, errorMessage: nil)
    }

    func accountBeginSignInAttempt() throws -> UInt64 {
        lock.lock()
        _accountSignInGeneration &+= 1
        let attempt = _accountSignInGeneration
        _accountEventLog.append("beginAttempt:\(attempt)")
        lock.unlock()
        return attempt
    }

    func accountVerifyEmailCode(
        email: String,
        challengeId: String,
        code: String,
        attempt: UInt64
    ) throws -> AccountActionOutcome {
        lock.lock()
        if attempt == 0 || _accountSignInGeneration != attempt {
            _accountEventLog.append("verifyStale:\(code):\(attempt)")
            lock.unlock()
            return AccountActionOutcome(ok: false, stale: true, errorMessage: nil)
        }
        _accountVerifyCalls.append((email: email, challengeId: challengeId, code: code))
        _accountEventLog.append("verify:\(code)")
        let handler = accountVerifyHandler
        lock.unlock()
        return handler?(email, challengeId, code)
            ?? AccountActionOutcome(ok: true, stale: false, errorMessage: nil)
    }

    func accountCancelPendingSignIn() throws {
        lock.lock()
        _accountSignInGeneration &+= 1
        _accountCancelSignInCount += 1
        _accountEventLog.append("cancel")
        lock.unlock()
    }

    func accountRefreshPage() throws {
        lock.lock()
        _accountRefreshCount += 1
        _accountEventLog.append("refresh")
        lock.unlock()
    }

    func accountResetPageState() throws {
        lock.lock()
        _accountResetPageCount += 1
        _accountEventLog.append("reset")
        lock.unlock()
    }

    func accountRemoveDevice(deviceId: String) throws -> AccountActionOutcome {
        lock.lock()
        _accountRemoveDeviceIds.append(deviceId)
        _accountEventLog.append("removeDevice:\(deviceId)")
        let handler = accountRemoveDeviceHandler
        lock.unlock()
        return handler?(deviceId)
            ?? AccountActionOutcome(ok: true, stale: false, errorMessage: nil)
    }

    func accountSignOut() throws {
        lock.lock()
        _accountSignOutCount += 1
        _accountEventLog.append("signOut")
        lock.unlock()
    }

    func accountDelete() throws -> AccountActionOutcome {
        lock.lock()
        _accountDeleteCount += 1
        let handler = accountDeleteHandler
        lock.unlock()
        return handler?()
            ?? AccountActionOutcome(ok: true, stale: false, errorMessage: nil)
    }

    func accountDismissRemovedNotice() throws {
        lock.lock(); _accountDismissRemovedCount += 1; lock.unlock()
    }

    func accountDismissCloudSyncAlert() throws {
        lock.lock()
        _accountDismissAlertCount += 1
        _accountEventLog.append("dismissAlert")
        lock.unlock()
    }

    func accountCheckSessionIfDue() throws {
        lock.lock(); _accountCheckSessionCount += 1; lock.unlock()
    }

    func ensureCloudOriginalImageLoaded(pasteId: Int64) throws -> Bool {
        lock.lock()
        _ensureOriginalImageIds.append(pasteId)
        let handler = ensureOriginalImageHandler
        lock.unlock()
        if let handler {
            return try handler(pasteId)
        }
        return true
    }
}

final class RecordingAccountSubscriptionHandle: AccountSubscriptionHandle, @unchecked Sendable {
    private let lock = NSLock()
    private var _cancelCount = 0

    var cancelCount: Int {
        lock.lock()
        defer { lock.unlock() }
        return _cancelCount
    }

    init() {
        super.init(noHandle: .init())
    }

    required init(unsafeFromHandle handle: UInt64) {
        super.init(unsafeFromHandle: handle)
    }

    override func cancel() {
        lock.lock()
        _cancelCount += 1
        lock.unlock()
    }
}

struct FakePermissionChecker: AccessibilityPermissionChecking {
    let trusted: Bool
    func isAccessibilityTrusted() -> Bool { trusted }
}

final class RecordingKeystrokeDispatcher: PasteKeystrokeDispatching, @unchecked Sendable {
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

func makeTestCard(id: Int64, preview: String = "item") -> PasteCardViewModel {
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
