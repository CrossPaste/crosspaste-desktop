import AppKit
import CrossPasteCore
import CrossPasteFFI
import Foundation
import XCTest

@MainActor
final class Phase4ParityTests: XCTestCase {
    // MARK: - P4-1: iPhone Duo platform icon & layered fill opacity

    func testDevicePlatformKindIphoneDuoMapsToFoldedIconWithTwoOpacityLayers() {
        XCTAssertEqual(DevicePlatformKind.iphoneDuo.icon, .deviceIphoneDuo)
        XCTAssertEqual(DevicePlatformKind.iphone.icon, .deviceIphone)

        guard case let .monochromeFill(layers) = CrossPasteIcon.deviceIphoneDuo.renderMode else {
            return XCTFail("Expected deviceIphoneDuo to render as monochromeFill")
        }
        XCTAssertEqual(layers.count, 2)
        XCTAssertFalse(layers[0].evenOdd)
        XCTAssertEqual(layers[0].opacity, 0.55, accuracy: 0.001)
        XCTAssertTrue(layers[1].evenOdd)
        XCTAssertEqual(layers[1].opacity, 1.0, accuracy: 0.001)

        let rendered = CrossPasteIcon.deviceIphoneDuo.nsImage(size: 24, tintColor: .systemBlue)
        XCTAssertNotNil(rendered)
    }

    // MARK: - P4-2: ColorPickerSheetView checkerboard dual-tile contrast

    func testColorCardTextContrastCompositesTranslucentColorsOverCheckerboard() {
        let lightSurface: UInt32 = 0xFFFF_FFFF
        let darkSurface: UInt32 = 0xFF1F_1F1F

        // Transparent black (#00000000) over the light checkerboard resolves to black text
        // with no extra backdrop because both light and dark tiles are bright enough (>= 4.5:1).
        let transparentBlack = Int32(bitPattern: 0x0000_0000)
        let lightTransparentStyle = CardColorAccessibility.resolveCheckerboardTextStyle(
            colorArgb: transparentBlack,
            surfaceArgb: lightSurface
        )
        XCTAssertEqual(lightTransparentStyle.textArgb, CardColorAccessibility.blackArgb)
        XCTAssertNil(lightTransparentStyle.badgeBackgroundArgb)

        // Very faint black (#1A000000) over the light checkerboard also resolves to bare black text.
        let faintBlack = Int32(bitPattern: 0x1A00_0000)
        let lightFaintStyle = CardColorAccessibility.resolveCheckerboardTextStyle(
            colorArgb: faintBlack,
            surfaceArgb: lightSurface
        )
        XCTAssertEqual(lightFaintStyle.textArgb, CardColorAccessibility.blackArgb)
        XCTAssertNil(lightFaintStyle.badgeBackgroundArgb)

        // Transparent black (#00000000) over the dark checkerboard spans high-contrast light and
        // dark tiles where neither bare black nor bare white reaches 4.5:1 across both tiles, so
        // it must supply an opaque dark pill backdrop with white text.
        let darkTransparentStyle = CardColorAccessibility.resolveCheckerboardTextStyle(
            colorArgb: transparentBlack,
            surfaceArgb: darkSurface
        )
        XCTAssertEqual(darkTransparentStyle.badgeBackgroundArgb, darkSurface)
        XCTAssertEqual(darkTransparentStyle.textArgb, CardColorAccessibility.whiteArgb)
        XCTAssertGreaterThanOrEqual(
            CardColorAccessibility.contrastRatio(darkTransparentStyle.textArgb, darkSurface),
            4.5
        )

        // Opaque dark color resolves to bare white text regardless of surface theme.
        let opaqueBlack = Int32(bitPattern: 0xFF00_0000)
        for surface in [lightSurface, darkSurface] {
            let style = CardColorAccessibility.resolveCheckerboardTextStyle(
                colorArgb: opaqueBlack,
                surfaceArgb: surface
            )
            XCTAssertEqual(style.textArgb, CardColorAccessibility.whiteArgb)
            XCTAssertNil(style.badgeBackgroundArgb)
        }

        // Opaque light color resolves to bare black text regardless of surface theme.
        let opaqueWhite = Int32(bitPattern: 0xFFFF_FFFF)
        for surface in [lightSurface, darkSurface] {
            let style = CardColorAccessibility.resolveCheckerboardTextStyle(
                colorArgb: opaqueWhite,
                surfaceArgb: surface
            )
            XCTAssertEqual(style.textArgb, CardColorAccessibility.blackArgb)
            XCTAssertNil(style.badgeBackgroundArgb)
        }
    }

    // MARK: - P4-3: InstallCliDialog startup gating & dismissal

    func testInstallCliPromptGatingMatchesKotlinStartupPrompts() {
        XCTAssertTrue(
            SettingsStore.shouldShowInstallCliPrompt(
                isAttached: true,
                showInstallCliPrompt: true,
                cliState: .notInstalled,
                hasBlockingModal: false
            )
        )

        // Detached host never prompts.
        XCTAssertFalse(
            SettingsStore.shouldShowInstallCliPrompt(
                isAttached: false,
                showInstallCliPrompt: true,
                cliState: .notInstalled,
                hasBlockingModal: false
            )
        )

        // Cleared config flag suppresses the prompt.
        XCTAssertFalse(
            SettingsStore.shouldShowInstallCliPrompt(
                isAttached: true,
                showInstallCliPrompt: false,
                cliState: .notInstalled,
                hasBlockingModal: false
            )
        )

        // Only `.notInstalled` triggers the one-time offer.
        for state in [
            CliSymlinkState.probing,
            .installed,
            .needsRepair,
            .translocated,
            .conflict,
            .externallyManaged,
            .binaryMissing,
        ] {
            XCTAssertFalse(
                SettingsStore.shouldShowInstallCliPrompt(
                    isAttached: true,
                    showInstallCliPrompt: true,
                    cliState: state,
                    hasBlockingModal: false
                ),
                "State \(state) should not trigger InstallCliDialog"
            )
        }

        // Higher-priority modals (e.g. user-opened Auto-Paste guidance dialog) win and prevent stacking.
        XCTAssertFalse(
            SettingsStore.shouldShowInstallCliPrompt(
                isAttached: true,
                showInstallCliPrompt: true,
                cliState: .notInstalled,
                hasBlockingModal: true
            )
        )
    }

    func testSettingsStoreProbesCliOnceAndDismissesPromptFlag() async {
        let store = SettingsStore(allowOfflineMutations: true)
        XCTAssertTrue(store.snapshot.showInstallCliPrompt)
        XCTAssertEqual(store.cliStartupProbeState, .probing)

        let expectation = XCTestExpectation(description: "CLI probe completes")
        let probeCount = LockedCounter()
        store.probeCliToolStatusIfNeeded {
            probeCount.increment()
            expectation.fulfill()
            return CliToolStatus(
                state: .notInstalled,
                commandName: "crosspaste",
                binaryPath: "/Applications/CrossPaste.app/Contents/MacOS/crosspaste-cli",
                linkPath: "/usr/local/bin/crosspaste",
                shells: []
            )
        }
        // Second call is a no-op once the one-time startup probe has started.
        store.probeCliToolStatusIfNeeded {
            probeCount.increment()
            return CliToolStatus(
                state: .installed,
                commandName: "crosspaste",
                binaryPath: "/Applications/CrossPaste.app/Contents/MacOS/crosspaste-cli",
                linkPath: "/usr/local/bin/crosspaste",
                shells: []
            )
        }

        await fulfillment(of: [expectation], timeout: 2.0)
        // Wait briefly for the MainActor assignment task.
        try? await Task.sleep(nanoseconds: 50_000_000)

        XCTAssertEqual(probeCount.value, 1)
        XCTAssertEqual(store.cliStartupProbeState, .notInstalled)
        XCTAssertTrue(store.isShowingInstallCliPrompt(hasBlockingModal: false))
        XCTAssertFalse(store.isShowingInstallCliPrompt(hasBlockingModal: true))

        store.dismissInstallCliPrompt()
        XCTAssertFalse(store.snapshot.showInstallCliPrompt)
        XCTAssertFalse(store.isShowingInstallCliPrompt(hasBlockingModal: false))
    }

    func testDismissingInstallCliPromptClosesModalForSessionEvenWhenPersistenceFails() async {
        let host = FailingSettingsProbeHost()
        let store = SettingsStore(allowOfflineMutations: false)
        store.attach(host: host)

        let cliExp = XCTestExpectation(description: "CLI probe completes")
        store.probeCliToolStatusIfNeeded {
            cliExp.fulfill()
            return CliToolStatus(
                state: .notInstalled,
                commandName: "crosspaste",
                binaryPath: "/Applications/CrossPaste.app/Contents/MacOS/crosspaste-cli",
                linkPath: "/usr/local/bin/crosspaste",
                shells: []
            )
        }
        await fulfillment(of: [cliExp], timeout: 2.0)
        try? await Task.sleep(nanoseconds: 50_000_000)

        XCTAssertTrue(store.isShowingInstallCliPrompt(hasBlockingModal: false))

        // Persistence fails, so snapshot stays `true`, error is surfaced, yet modal still closes for this session.
        store.dismissInstallCliPrompt()
        XCTAssertTrue(store.snapshot.showInstallCliPrompt)
        XCTAssertNotNil(store.lastErrorMessage)
        XCTAssertFalse(store.isShowingInstallCliPrompt(hasBlockingModal: false))
    }

    func testRefreshLaunchAtLoginReconcilesStateAndClearsLaunchAtLoginError() async {
        let host = FailingSettingsProbeHost()
        let initial = SettingsStore.defaultSnapshot()
        let disabledSnap = SettingsSnapshot(
            revision: 1,
            appVersion: initial.appVersion,
            languageCode: initial.languageCode,
            font: initial.font,
            themeMode: initial.themeMode,
            enableAutoStartUp: false,
            autoDownloadUpdate: initial.autoDownloadUpdate,
            enableDebugMode: initial.enableDebugMode,
            searchWindowHeight: initial.searchWindowHeight,
            enableSearchWindowAnimation: initial.enableSearchWindowAnimation,
            searchWindowCoverTaskbar: initial.searchWindowCoverTaskbar,
            showDockIcon: initial.showDockIcon,
            showPastePanelButton: initial.showPastePanelButton,
            pastePanelButtonSize: initial.pastePanelButtonSize,
            enablePasteboardListening: initial.enablePasteboardListening,
            pastePrimaryTypeOnly: initial.pastePrimaryTypeOnly,
            legacySoftwareCompatibility: initial.legacySoftwareCompatibility,
            enableUrlPreview: initial.enableUrlPreview,
            enableSoundEffect: initial.enableSoundEffect,
            sourceExclusions: initial.sourceExclusions,
            sourceExclusionPatterns: initial.sourceExclusionPatterns,
            enableRecordText: initial.enableRecordText,
            enableRecordUrl: initial.enableRecordUrl,
            enableRecordHtml: initial.enableRecordHtml,
            enableRecordRtf: initial.enableRecordRtf,
            enableRecordImage: initial.enableRecordImage,
            enableRecordFile: initial.enableRecordFile,
            enableRecordColor: initial.enableRecordColor,
            maxNonFilePasteSizeMib: initial.maxNonFilePasteSizeMib,
            maxBackupFileSizeMib: initial.maxBackupFileSizeMib,
            largeFileDestinationPath: initial.largeFileDestinationPath,
            resolvedLargeFileDestinationPath: initial.resolvedLargeFileDestinationPath,
            port: initial.port,
            enableDiscovery: initial.enableDiscovery,
            useNetworkInterfaces: initial.useNetworkInterfaces,
            unresolvedLegacyNetworkInterfaces: initial.unresolvedLegacyNetworkInterfaces,
            enableEncryptSync: initial.enableEncryptSync,
            enableClipboardRelay: initial.enableClipboardRelay,
            enableAutoPastePull: initial.enableAutoPastePull,
            enableAutoPullWriteClipboard: initial.enableAutoPullWriteClipboard,
            enableRemoteShowPairingCode: initial.enableRemoteShowPairingCode,
            enableCloudSync: initial.enableCloudSync,
            cloudAllowSend: initial.cloudAllowSend,
            cloudAllowReceive: initial.cloudAllowReceive,
            enableCloudHistoryBackup: initial.enableCloudHistoryBackup,
            autoDownloadCloudOriginalImage: initial.autoDownloadCloudOriginalImage,
            cloudAutoUploadMaxSizeMib: initial.cloudAutoUploadMaxSizeMib,
            enableSyncText: initial.enableSyncText,
            enableSyncUrl: initial.enableSyncUrl,
            enableSyncHtml: initial.enableSyncHtml,
            enableSyncRtf: initial.enableSyncRtf,
            enableSyncImage: initial.enableSyncImage,
            enableSyncFile: initial.enableSyncFile,
            enableSyncColor: initial.enableSyncColor,
            enabledSyncFileSizeLimit: initial.enabledSyncFileSizeLimit,
            maxSyncFileSizeMib: initial.maxSyncFileSizeMib,
            useDefaultStoragePath: initial.useDefaultStoragePath,
            storagePath: initial.storagePath,
            effectiveStoragePath: initial.effectiveStoragePath,
            enableExpirationCleanup: initial.enableExpirationCleanup,
            imageCleanTimeIndex: initial.imageCleanTimeIndex,
            fileCleanTimeIndex: initial.fileCleanTimeIndex,
            textRetentionMinutes: initial.textRetentionMinutes,
            clearSystemClipboardOnExpire: initial.clearSystemClipboardOnExpire,
            enableThresholdCleanup: initial.enableThresholdCleanup,
            maxStorageMib: initial.maxStorageMib,
            cleanupPercentage: initial.cleanupPercentage,
            showTutorial: initial.showTutorial,
            lastSeenChangelogVersion: initial.lastSeenChangelogVersion,
            showChangelogBadge: initial.showChangelogBadge,
            ocrLanguage: initial.ocrLanguage,
            useManualProxy: initial.useManualProxy,
            proxyType: initial.proxyType,
            proxyHost: initial.proxyHost,
            proxyPort: initial.proxyPort,
            showGrantAccessibility: initial.showGrantAccessibility,
            showInstallCliPrompt: initial.showInstallCliPrompt,
            enableMcpServer: initial.enableMcpServer,
            mcpServerPort: initial.mcpServerPort
        )
        let enabledSnap = SettingsSnapshot(
            revision: 2,
            appVersion: initial.appVersion,
            languageCode: initial.languageCode,
            font: initial.font,
            themeMode: initial.themeMode,
            enableAutoStartUp: true,
            autoDownloadUpdate: initial.autoDownloadUpdate,
            enableDebugMode: initial.enableDebugMode,
            searchWindowHeight: initial.searchWindowHeight,
            enableSearchWindowAnimation: initial.enableSearchWindowAnimation,
            searchWindowCoverTaskbar: initial.searchWindowCoverTaskbar,
            showDockIcon: initial.showDockIcon,
            showPastePanelButton: initial.showPastePanelButton,
            pastePanelButtonSize: initial.pastePanelButtonSize,
            enablePasteboardListening: initial.enablePasteboardListening,
            pastePrimaryTypeOnly: initial.pastePrimaryTypeOnly,
            legacySoftwareCompatibility: initial.legacySoftwareCompatibility,
            enableUrlPreview: initial.enableUrlPreview,
            enableSoundEffect: initial.enableSoundEffect,
            sourceExclusions: initial.sourceExclusions,
            sourceExclusionPatterns: initial.sourceExclusionPatterns,
            enableRecordText: initial.enableRecordText,
            enableRecordUrl: initial.enableRecordUrl,
            enableRecordHtml: initial.enableRecordHtml,
            enableRecordRtf: initial.enableRecordRtf,
            enableRecordImage: initial.enableRecordImage,
            enableRecordFile: initial.enableRecordFile,
            enableRecordColor: initial.enableRecordColor,
            maxNonFilePasteSizeMib: initial.maxNonFilePasteSizeMib,
            maxBackupFileSizeMib: initial.maxBackupFileSizeMib,
            largeFileDestinationPath: initial.largeFileDestinationPath,
            resolvedLargeFileDestinationPath: initial.resolvedLargeFileDestinationPath,
            port: initial.port,
            enableDiscovery: initial.enableDiscovery,
            useNetworkInterfaces: initial.useNetworkInterfaces,
            unresolvedLegacyNetworkInterfaces: initial.unresolvedLegacyNetworkInterfaces,
            enableEncryptSync: initial.enableEncryptSync,
            enableClipboardRelay: initial.enableClipboardRelay,
            enableAutoPastePull: initial.enableAutoPastePull,
            enableAutoPullWriteClipboard: initial.enableAutoPullWriteClipboard,
            enableRemoteShowPairingCode: initial.enableRemoteShowPairingCode,
            enableCloudSync: initial.enableCloudSync,
            cloudAllowSend: initial.cloudAllowSend,
            cloudAllowReceive: initial.cloudAllowReceive,
            enableCloudHistoryBackup: initial.enableCloudHistoryBackup,
            autoDownloadCloudOriginalImage: initial.autoDownloadCloudOriginalImage,
            cloudAutoUploadMaxSizeMib: initial.cloudAutoUploadMaxSizeMib,
            enableSyncText: initial.enableSyncText,
            enableSyncUrl: initial.enableSyncUrl,
            enableSyncHtml: initial.enableSyncHtml,
            enableSyncRtf: initial.enableSyncRtf,
            enableSyncImage: initial.enableSyncImage,
            enableSyncFile: initial.enableSyncFile,
            enableSyncColor: initial.enableSyncColor,
            enabledSyncFileSizeLimit: initial.enabledSyncFileSizeLimit,
            maxSyncFileSizeMib: initial.maxSyncFileSizeMib,
            useDefaultStoragePath: initial.useDefaultStoragePath,
            storagePath: initial.storagePath,
            effectiveStoragePath: initial.effectiveStoragePath,
            enableExpirationCleanup: initial.enableExpirationCleanup,
            imageCleanTimeIndex: initial.imageCleanTimeIndex,
            fileCleanTimeIndex: initial.fileCleanTimeIndex,
            textRetentionMinutes: initial.textRetentionMinutes,
            clearSystemClipboardOnExpire: initial.clearSystemClipboardOnExpire,
            enableThresholdCleanup: initial.enableThresholdCleanup,
            maxStorageMib: initial.maxStorageMib,
            cleanupPercentage: initial.cleanupPercentage,
            showTutorial: initial.showTutorial,
            lastSeenChangelogVersion: initial.lastSeenChangelogVersion,
            showChangelogBadge: initial.showChangelogBadge,
            ocrLanguage: initial.ocrLanguage,
            useManualProxy: initial.useManualProxy,
            proxyType: initial.proxyType,
            proxyHost: initial.proxyHost,
            proxyPort: initial.proxyPort,
            showGrantAccessibility: initial.showGrantAccessibility,
            showInstallCliPrompt: initial.showInstallCliPrompt,
            enableMcpServer: initial.enableMcpServer,
            mcpServerPort: initial.mcpServerPort
        )
        host.currentSnapshotOverride = disabledSnap
        host.refreshedLaunchAtLoginSnapshot = enabledSnap

        let store = SettingsStore(allowOfflineMutations: false)
        store.attach(host: host)
        XCTAssertFalse(store.snapshot.enableAutoStartUp)

        // Simulated RequiresApproval rejection sets the error banner.
        XCTAssertFalse(store.update(SettingsPatch(enableAutoStartUp: true)))
        XCTAssertNotNil(store.lastErrorMessage)

        // User approves in System Settings and switches back -> refreshLaunchAtLogin updates state
        // and clears the stale launch-at-login error banner.
        store.refreshLaunchAtLogin()
        for _ in 0..<40 where !store.snapshot.enableAutoStartUp || store.lastErrorMessage != nil {
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertTrue(store.snapshot.enableAutoStartUp)
        XCTAssertNil(store.lastErrorMessage)
    }
}

private final class FailingSettingsProbeHost: AppHostProtocol, @unchecked Sendable {
    var currentSnapshotOverride: SettingsSnapshot?
    var refreshedLaunchAtLoginSnapshot: SettingsSnapshot?

    func currentSettings() throws -> SettingsSnapshot {
        currentSnapshotOverride ?? SettingsStore.defaultSnapshot()
    }
    func refreshLaunchAtLogin() throws -> SettingsSnapshot {
        if let refreshedLaunchAtLoginSnapshot {
            return refreshedLaunchAtLoginSnapshot
        }
        return try currentSettings()
    }
    func updateSettings(patch: SettingsPatch) throws -> SettingsSnapshot {
        throw NSError(
            domain: "FailingSettingsProbeHost",
            code: 1,
            userInfo: [NSLocalizedDescriptionKey: "config file locked"]
        )
    }

    // Minimal stubs for unused AppHostProtocol members
    func addDeviceManually(ip: String, port: UInt16) throws -> AddDeviceOutcome {
        throw NSError(domain: "FailingSettingsProbeHost", code: 0)
    }
    func appInstanceId() -> String { "probe" }
    func appVersion() -> String { "3.0.0" }
    func isFirstLaunch() -> Bool { false }
    func blockNearbyDevice(appInstanceId: String) throws {}
    func cancelCut(pasteId: Int64) throws {}
    func checkStorageMigrationPath(path: String) throws -> String? { nil }
    func clearUntaggedPastes() throws -> UInt64 { 0 }
    func validateLargeFileDestination(path: String) throws -> String? { nil }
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
    func migrateStorageAndShutdown(targetPath: String) throws {}
    func exportPastes(request: ExportRequest, listener: TransferProgressListener?) throws -> ExportResult {
        .success(fileName: "empty.data", exportedCount: 0)
    }
    func importPastes(archivePath: String, listener: TransferProgressListener?) throws -> ImportResult {
        .completed(successCount: 0, totalCount: 0)
    }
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
    func isRunning() -> Bool { true }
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
        throw NSError(domain: "FailingSettingsProbeHost", code: 0)
    }
    func pairingV3Reject(sessionId: String) throws -> Bool { false }
    func pairingV3RenewAcceptanceWindow() throws {}
    func pairingV3Restart(sessionId: String, peerAppInstanceId: String) throws -> PairingV3UiResult {
        throw NSError(domain: "FailingSettingsProbeHost", code: 0)
    }
    func pairingV3Start(peerAppInstanceId: String) throws -> PairingV3UiResult {
        throw NSError(domain: "FailingSettingsProbeHost", code: 0)
    }
    func pairingV3SubmitPin(sessionId: String, pin: String) throws -> PairingV3UiResult {
        throw NSError(domain: "FailingSettingsProbeHost", code: 0)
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
        throw NSError(domain: "FailingSettingsProbeHost", code: 0)
    }
    func subscribeHistory(initialQuery: HistoryQuery, listener: HistoryListener) throws -> SubscriptionHandle {
        throw NSError(domain: "FailingSettingsProbeHost", code: 0)
    }
    func subscribeLocale(listener: LocaleListener) throws -> LocaleSubscriptionHandle {
        throw NSError(domain: "FailingSettingsProbeHost", code: 0)
    }
    func subscribeNotifications(listener: NotificationListener) throws -> NotificationSubscriptionHandle {
        throw NSError(domain: "FailingSettingsProbeHost", code: 0)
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
        throw NSError(domain: "FailingSettingsProbeHost", code: 0)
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
        throw NSError(domain: "FailingSettingsProbeHost", code: 0)
    }
    func runPluginOnPaste(directoryPath: String, pasteId: Int64, actionId: String?) throws -> PluginRunResult {
        PluginRunResult(openedUrl: nil)
    }
    func consumeDroppedContent(payload: DroppedPastePayload) throws -> Int64? { nil }
    func subscribeSettings(listener: SettingsListener) throws -> SettingsSubscriptionHandle {
        throw NSError(domain: "FailingSettingsProbeHost", code: 0)
    }
    func currentNetworkInterfaces() throws -> NetworkInterfacesSnapshot {
        NetworkInterfacesSnapshot(revision: 1, interfaces: [])
    }
    func subscribeNetworkInterfaces(listener: NetworkInterfacesListener) throws -> NetworkInterfacesSubscriptionHandle {
        throw NSError(domain: "FailingSettingsProbeHost", code: 0)
    }
    func currentSyncProgress() throws -> SyncProgressSnapshot {
        SyncProgressSnapshot(revision: 1, items: [])
    }
    func subscribeSyncProgress(listener: SyncProgressListener) throws -> SyncProgressSubscriptionHandle {
        throw NSError(domain: "FailingSettingsProbeHost", code: 0)
    }
    func notifyNetworkChanged() throws {}
    func notifySystemWake() throws {}
    func subscribeShortcuts(listener: ShortcutsListener) throws -> ShortcutsSubscriptionHandle {
        throw NSError(domain: "FailingSettingsProbeHost", code: 0)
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
    func updateShortcut(action: ShortcutAction, keyCodes: [Int32]) throws -> ShortcutUpdateResult {
        .updated(snapshot: CrossPasteFFI.defaultShortcutsSnapshot())
    }
    func updateTagColor(tagId: Int64, color: Int64) throws {}
}

private final class LockedCounter: @unchecked Sendable {
    private let lock = NSLock()
    private var count = 0

    func increment() {
        lock.lock()
        count += 1
        lock.unlock()
    }

    var value: Int {
        lock.lock()
        defer { lock.unlock() }
        return count
    }
}
