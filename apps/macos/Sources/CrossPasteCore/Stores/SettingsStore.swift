import AppKit
import CrossPasteFFI
import Foundation
import SwiftUI

/// Shared observable settings store backed by Rust's abstracted `ConfigManager` / `ConfigStore`.
///
/// Publishes typed `SettingsSnapshot` updates and applies live macOS appearance (`NSApp.appearance`)
/// whenever `themeMode` changes.
@MainActor
public final class SettingsStore: ObservableObject {
    @Published public private(set) var snapshot: SettingsSnapshot
    @Published public private(set) var networkInterfaces: [NetworkInterfaceViewModel] = []
    @Published public private(set) var isLoadingNetworkInterfaces: Bool = true
    @Published public private(set) var isAttached: Bool = false
    @Published public private(set) var cliStartupProbeState: CliSymlinkState = .probing
    @Published public private(set) var hasDismissedInstallCliPromptInSession: Bool = false
    @Published public var lastErrorMessage: String?

    /// Only unit tests and SwiftUI previews should allow in-memory mutations while detached from a
    /// live Rust host; in production, writes require an attached host so edits are never silently lost.
    public let allowOfflineMutations: Bool

    /// Invoked on the main actor whenever a new settings snapshot arrives.
    public var onSettingsChanged: ((SettingsSnapshot) -> Void)?

    private weak var localeStore: LocaleStore?
    private var host: AppHostProtocol?
    private let settingsSubscription = ManagedSubscription<SettingsSubscriptionHandle> { $0.cancel() }
    private let networkInterfacesSubscription = ManagedSubscription<NetworkInterfacesSubscriptionHandle> { $0.cancel() }
    private var appliedHostRevision: UInt64 = 0
    private var appliedNetworkInterfacesRevision: UInt64 = 0
    private var hasStartedCliStartupProbe: Bool = false
    private var lastErrorWasLaunchAtLogin: Bool = false

    public init(
        initialSnapshot: SettingsSnapshot = SettingsStore.defaultSnapshot(),
        allowOfflineMutations: Bool = false,
        localeStore: LocaleStore? = nil
    ) {
        self.snapshot = initialSnapshot
        self.allowOfflineMutations = allowOfflineMutations
        self.localeStore = localeStore
    }

    private var stillStartingMessage: String {
        localeStore?.t("crosspaste_still_starting")
            ?? translateForLocale(locale: "en", key: "crosspaste_still_starting", args: [])
    }

    public nonisolated static func defaultSnapshot() -> SettingsSnapshot {
        SettingsSnapshot(
            revision: 0,
            appVersion: Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String ?? "3.0.1",
            languageCode: nil,
            font: "",
            themeMode: .system,
            enableAutoStartUp: true,
            autoDownloadUpdate: true,
            enableDebugMode: false,
            searchWindowHeight: UInt32(SearchWindowMetrics.defaultHeight),
            enableSearchWindowAnimation: true,
            searchWindowCoverTaskbar: false,
            showDockIcon: true,
            showPastePanelButton: false,
            pastePanelButtonSize: .normal,
            enablePasteboardListening: true,
            pastePrimaryTypeOnly: true,
            legacySoftwareCompatibility: false,
            enableUrlPreview: true,
            enableSoundEffect: true,
            sourceExclusions: [],
            sourceExclusionPatterns: [],
            enableRecordText: true,
            enableRecordUrl: true,
            enableRecordHtml: true,
            enableRecordRtf: true,
            enableRecordImage: true,
            enableRecordFile: true,
            enableRecordColor: true,
            maxNonFilePasteSizeMib: 8,
            maxBackupFileSizeMib: 32,
            largeFileDestinationPath: "",
            resolvedLargeFileDestinationPath: "",
            port: 13129,
            enableDiscovery: true,
            useNetworkInterfaces: [],
            unresolvedLegacyNetworkInterfaces: [],
            enableEncryptSync: false,
            enableClipboardRelay: false,
            enableAutoPastePull: true,
            enableAutoPullWriteClipboard: false,
            enableRemoteShowPairingCode: true,
            enableCloudSync: true,
            cloudAllowSend: true,
            cloudAllowReceive: true,
            enableCloudHistoryBackup: false,
            autoDownloadCloudOriginalImage: true,
            cloudAutoUploadMaxSizeMib: 25,
            enableSyncText: true,
            enableSyncUrl: true,
            enableSyncHtml: true,
            enableSyncRtf: true,
            enableSyncImage: true,
            enableSyncFile: true,
            enableSyncColor: true,
            enabledSyncFileSizeLimit: true,
            maxSyncFileSizeMib: 512,
            useDefaultStoragePath: true,
            storagePath: "",
            effectiveStoragePath: "",
            enableExpirationCleanup: true,
            imageCleanTimeIndex: 6,
            fileCleanTimeIndex: 6,
            textRetentionMinutes: 0,
            clearSystemClipboardOnExpire: false,
            enableThresholdCleanup: true,
            maxStorageMib: 2048,
            cleanupPercentage: 20,
            showTutorial: true,
            lastSeenChangelogVersion: "",
            showChangelogBadge: false,
            ocrLanguage: "",
            useManualProxy: false,
            proxyType: "HTTP",
            proxyHost: "127.0.0.1",
            proxyPort: "7890",
            showGrantAccessibility: true,
            showInstallCliPrompt: true,
            enableMcpServer: false,
            mcpServerPort: 13130
        )
    }

    public func attach(host: AppHostProtocol) {
        detach()
        self.host = host
        self.isAttached = true
        self.appliedHostRevision = 0
        self.lastErrorMessage = nil
        self.lastErrorWasLaunchAtLogin = false
        if let initial = try? host.currentSettings() {
            applySnapshot(initial, enforceMonotonicRevision: true)
        }

        let bridge = SettingsListenerBridge { [weak self] next in
            self?.applySnapshot(next, enforceMonotonicRevision: true)
        }
        do {
            try settingsSubscription.attach(bridge: bridge) {
                try host.subscribeSettings(listener: bridge)
            }
        } catch {
            // Host may already be shutting down; keep the last known snapshot.
        }

        self.isLoadingNetworkInterfaces = true
        self.appliedNetworkInterfacesRevision = 0
        let netBridge = NetworkInterfacesListenerBridge { [weak self] next in
            self?.applyNetworkInterfacesSnapshot(next)
        }
        do {
            try networkInterfacesSubscription.attach(bridge: netBridge) {
                try host.subscribeNetworkInterfaces(listener: netBridge)
            }
        } catch {
            self.isLoadingNetworkInterfaces = false
        }
    }

    public func detach() {
        settingsSubscription.detach()
        networkInterfacesSubscription.detach()
        host = nil
        isAttached = false
        appliedHostRevision = 0
        appliedNetworkInterfacesRevision = 0
        hasStartedCliStartupProbe = false
        cliStartupProbeState = .probing
        hasDismissedInstallCliPromptInSession = false
    }

    /// Probes the bundled CLI symlink state once after the host attaches so the one-time
    /// `InstallCliDialog` prompt can decide whether to appear without blocking the main thread.
    public func probeCliToolStatusIfNeeded(
        inspector: @escaping @Sendable () -> CliToolStatus = { inspectCliTool(probeShells: false) }
    ) {
        guard !hasStartedCliStartupProbe,
              isAttached || allowOfflineMutations,
              snapshot.showInstallCliPrompt
        else {
            return
        }
        hasStartedCliStartupProbe = true
        DispatchQueue.global(qos: .userInitiated).async { [weak self] in
            let status = inspector()
            Task { @MainActor [weak self] in
                guard let self, self.isAttached || self.allowOfflineMutations else { return }
                self.cliStartupProbeState = status.state
            }
        }
    }

    public func markCliToolInstalled() {
        cliStartupProbeState = .installed
    }

    public func dismissInstallCliPrompt() {
        hasDismissedInstallCliPromptInSession = true
        _ = update(SettingsPatch(showInstallCliPrompt: false))
    }

    /// 1:1 with Kotlin `MainWindow.kt` `StartupPrompts`: shows the one-time macOS CLI install
    /// offer only when the host is attached, `showInstallCliPrompt` is enabled, the user has not
    /// already dismissed it in this session, the CLI symlink probe reported `.notInstalled`, and
    /// no higher-priority modal (such as `GrantAccessibilityDialog`) is pending or displayed.
    public static func shouldShowInstallCliPrompt(
        isAttached: Bool,
        showInstallCliPrompt: Bool,
        cliState: CliSymlinkState,
        hasBlockingModal: Bool,
        dismissedInSession: Bool = false
    ) -> Bool {
        isAttached
            && showInstallCliPrompt
            && !dismissedInSession
            && cliState == .notInstalled
            && !hasBlockingModal
    }

    public func isShowingInstallCliPrompt(hasBlockingModal: Bool) -> Bool {
        Self.shouldShowInstallCliPrompt(
            isAttached: isAttached || allowOfflineMutations,
            showInstallCliPrompt: snapshot.showInstallCliPrompt,
            cliState: cliStartupProbeState,
            hasBlockingModal: hasBlockingModal,
            dismissedInSession: hasDismissedInstallCliPromptInSession
        )
    }

    /// Applies a partial settings update through Rust's `ConfigStore` abstraction.
    @discardableResult
    public func update(_ patch: SettingsPatch) -> Bool {
        guard let host else {
            if allowOfflineMutations {
                applyOfflinePatch(patch)
                return true
            }
            lastErrorMessage = stillStartingMessage
            return false
        }
        do {
            let next = try host.updateSettings(patch: patch)
            lastErrorMessage = nil
            lastErrorWasLaunchAtLogin = false
            applySnapshot(next, enforceMonotonicRevision: true)
            return true
        } catch {
            let message = CrossPasteErrorFormatter.describe(error)
            ShellLogger.warn("SettingsStore", "Failed to update settings: \(message)")
            lastErrorMessage = message
            lastErrorWasLaunchAtLogin = patch.enableAutoStartUp != nil
            return false
        }
    }

    /// Reconciles `enableAutoStartUp` against live macOS `SMAppService.mainApp.status` off the
    /// main thread so changes made in System Settings > General > Login Items & Extensions (such
    /// as approving a `RequiresApproval` login item or manually toggling CrossPaste) reflect
    /// immediately when Settings opens or the app returns to the foreground.
    public func refreshLaunchAtLogin() {
        guard let host else { return }
        let previousEnabled = snapshot.enableAutoStartUp
        DispatchQueue.global(qos: .utility).async { [weak self] in
            guard let next = try? host.refreshLaunchAtLogin() else { return }
            Task { @MainActor [weak self] in
                guard let self else { return }
                self.applySnapshot(next, enforceMonotonicRevision: true)
                if self.lastErrorWasLaunchAtLogin
                    && (next.enableAutoStartUp || next.enableAutoStartUp != previousEnabled)
                {
                    self.lastErrorMessage = nil
                    self.lastErrorWasLaunchAtLogin = false
                }
            }
        }
    }

    /// Runs a settings update off the main thread (used for operations that perform socket bind/stop
    /// such as toggling or rebinding the local MCP server) and publishes the result on `@MainActor`.
    public func updateAsync(
        _ patch: SettingsPatch,
        completion: @escaping @MainActor (Bool) -> Void = { _ in }
    ) {
        guard let host else {
            if allowOfflineMutations {
                applyOfflinePatch(patch)
                completion(true)
                return
            }
            lastErrorMessage = stillStartingMessage
            completion(false)
            return
        }
        DispatchQueue.global(qos: .userInitiated).async { [weak self] in
            do {
                let next = try host.updateSettings(patch: patch)
                Task { @MainActor [weak self] in
                    self?.lastErrorMessage = nil
                    self?.applySnapshot(next, enforceMonotonicRevision: true)
                    completion(true)
                }
            } catch {
                let message = CrossPasteErrorFormatter.describe(error)
                Task { @MainActor [weak self] in
                    self?.lastErrorMessage = message
                    completion(false)
                }
            }
        }
    }

    public func distinctPasteSources() -> [String] {
        (try? host?.distinctPasteSources()) ?? []
    }

    public func resolveSourceIconPath(for source: String) -> String? {
        (try? host?.resolveSourceIconPath(source: source)) ?? nil
    }

    public func seedChangelogVersionIfNeeded() {
        guard let host else { return }
        if let updated = try? host.seedChangelogVersionIfNeeded() {
            applySnapshot(updated, enforceMonotonicRevision: true)
        }
    }

    public func pluginsDirectory() -> String? {
        try? host?.pluginsDirectory()
    }

    public func addSourceExclusion(_ source: String) {
        guard !source.isEmpty else { return }
        var current = snapshot.sourceExclusions
        guard !current.contains(source) else { return }
        current.append(source)
        update(SettingsPatch(sourceExclusions: current))
    }

    public func removeSourceExclusion(_ source: String) {
        let updated = snapshot.sourceExclusions.filter { $0 != source }
        guard updated != snapshot.sourceExclusions else { return }
        update(SettingsPatch(sourceExclusions: updated))
    }

    @discardableResult
    public func addSourceExclusionPattern(_ pattern: String) -> Bool {
        let trimmed = pattern.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return false }
        var current = snapshot.sourceExclusionPatterns
        if current.contains(where: { $0.caseInsensitiveCompare(trimmed) == .orderedSame }) {
            return false
        }
        current.append(trimmed)
        return update(SettingsPatch(sourceExclusionPatterns: current))
    }

    public func removeSourceExclusionPattern(_ pattern: String) {
        let updated = snapshot.sourceExclusionPatterns.filter { $0 != pattern }
        guard updated != snapshot.sourceExclusionPatterns else { return }
        update(SettingsPatch(sourceExclusionPatterns: updated))
    }

    /// Toggles local network discovery matching Kotlin `NetworkSettingsContentView.kt`:
    /// - Enabling picks the preferred sorted active interface (or `[]` while offline so the
    ///   resolver auto-selects once an interface appears) and commits both fields atomically.
    /// - Disabling clears `useNetworkInterfaces` to `[]` and turns `enableDiscovery` off.
    @discardableResult
    public func setDiscoveryEnabled(_ enabled: Bool) -> Bool {
        if enabled {
            let preferred = networkInterfaces.first?.name
            let nextInterfaces = preferred.map { [$0] } ?? []
            return update(
                SettingsPatch(
                    enableDiscovery: true,
                    useNetworkInterfaces: nextInterfaces
                )
            )
        } else {
            return update(
                SettingsPatch(
                    enableDiscovery: false,
                    useNetworkInterfaces: []
                )
            )
        }
    }

    /// Toggles a single network interface checkbox matching Kotlin `NetworkSettingsContentView.kt`:
    /// adds or removes `interfaceName` and automatically sets `enableDiscovery = !next.isEmpty`.
    @discardableResult
    public func toggleNetworkInterface(_ interfaceName: String, isChecked: Bool) -> Bool {
        var next = snapshot.useNetworkInterfaces
        if isChecked {
            if !next.contains(interfaceName) {
                next.append(interfaceName)
            }
        } else {
            next.removeAll { $0 == interfaceName }
        }
        return update(
            SettingsPatch(
                enableDiscovery: !next.isEmpty,
                useNetworkInterfaces: next
            )
        )
    }

    /// Replaces the live network interface list in detached previews and unit tests.
    public func setNetworkInterfacesForTesting(_ interfaces: [NetworkInterfaceViewModel]) {
        networkInterfaces = interfaces
        isLoadingNetworkInterfaces = false
    }

    private func applyNetworkInterfacesSnapshot(_ next: NetworkInterfacesSnapshot) {
        if next.revision < appliedNetworkInterfacesRevision {
            return
        }
        appliedNetworkInterfacesRevision = next.revision
        networkInterfaces = next.interfaces
        isLoadingNetworkInterfaces = false
    }

    public static func applyAppearance(for themeMode: ThemeMode) {
        if let app = NSApp {
            switch themeMode {
            case .light:
                app.appearance = NSAppearance(named: .aqua)
            case .dark:
                app.appearance = NSAppearance(named: .darkAqua)
            case .system:
                app.appearance = nil
            }
        }
        SystemAppearanceObserver.shared.refresh()
    }

    private func applySnapshot(_ next: SettingsSnapshot, enforceMonotonicRevision: Bool = false) {
        if enforceMonotonicRevision {
            if next.revision < appliedHostRevision {
                return
            }
            appliedHostRevision = next.revision
        }
        let changed = next != snapshot
        // Update NSApp.appearance and refresh SystemAppearanceObserver before publishing `snapshot`
        // so SwiftUI views and window controllers read the live OS appearance immediately when
        // transitioning to `.system`.
        Self.applyAppearance(for: next.themeMode)
        snapshot = next
        if changed {
            onSettingsChanged?(next)
        }
    }

    /// Fallback mutation when running detached in SwiftUI previews or unit tests.
    private func applyOfflinePatch(_ patch: SettingsPatch) {
        var next = snapshot
        next.revision += 1
        if let v = patch.font { next.font = v }
        if let v = patch.themeMode { next.themeMode = v }
        if let v = patch.enableAutoStartUp { next.enableAutoStartUp = v }
        if let v = patch.autoDownloadUpdate { next.autoDownloadUpdate = v }
        if let v = patch.enableDebugMode { next.enableDebugMode = v }
        if let v = patch.searchWindowHeight {
            let clamped = min(max(Int(v), Int(SearchWindowMetrics.minHeight)), Int(SearchWindowMetrics.maxHeight))
            next.searchWindowHeight = UInt32(clamped)
        }
        if let v = patch.enableSearchWindowAnimation { next.enableSearchWindowAnimation = v }
        if let v = patch.searchWindowCoverTaskbar { next.searchWindowCoverTaskbar = v }
        if let v = patch.showDockIcon { next.showDockIcon = v }
        if let v = patch.showPastePanelButton { next.showPastePanelButton = v }
        if let v = patch.pastePanelButtonSize { next.pastePanelButtonSize = v }
        if let v = patch.enablePasteboardListening { next.enablePasteboardListening = v }
        if let v = patch.pastePrimaryTypeOnly { next.pastePrimaryTypeOnly = v }
        if let v = patch.legacySoftwareCompatibility { next.legacySoftwareCompatibility = v }
        if let v = patch.enableUrlPreview { next.enableUrlPreview = v }
        if let v = patch.enableSoundEffect { next.enableSoundEffect = v }
        if let v = patch.sourceExclusions {
            var deduped: [String] = []
            for item in v where !item.isEmpty && !deduped.contains(item) {
                deduped.append(item)
            }
            next.sourceExclusions = deduped
        }
        if let v = patch.sourceExclusionPatterns {
            var deduped: [String] = []
            for raw in v {
                let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
                guard !trimmed.isEmpty else { continue }
                if !deduped.contains(where: { $0.caseInsensitiveCompare(trimmed) == .orderedSame }) {
                    deduped.append(trimmed)
                }
            }
            next.sourceExclusionPatterns = deduped
        }
        if let v = patch.enableRecordText { next.enableRecordText = v }
        if let v = patch.enableRecordUrl { next.enableRecordUrl = v }
        if let v = patch.enableRecordHtml { next.enableRecordHtml = v }
        if let v = patch.enableRecordRtf { next.enableRecordRtf = v }
        if let v = patch.enableRecordImage { next.enableRecordImage = v }
        if let v = patch.enableRecordFile { next.enableRecordFile = v }
        if let v = patch.enableRecordColor { next.enableRecordColor = v }
        if let v = patch.maxNonFilePasteSizeMib { next.maxNonFilePasteSizeMib = v }
        if let v = patch.maxBackupFileSizeMib { next.maxBackupFileSizeMib = v }
        if let v = patch.largeFileDestinationPath {
            next.largeFileDestinationPath = v
            if !v.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                next.resolvedLargeFileDestinationPath = v
            }
        }
        if let v = patch.port { next.port = v }
        if let v = patch.enableDiscovery { next.enableDiscovery = v }
        if let v = patch.useNetworkInterfaces {
            var deduped: [String] = []
            for name in v {
                let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
                if !trimmed.isEmpty && !deduped.contains(trimmed) {
                    deduped.append(trimmed)
                }
            }
            next.useNetworkInterfaces = deduped
        }
        if let v = patch.enableEncryptSync { next.enableEncryptSync = v }
        if let v = patch.enableClipboardRelay { next.enableClipboardRelay = v }
        if let v = patch.enableAutoPastePull { next.enableAutoPastePull = v }
        if let v = patch.enableAutoPullWriteClipboard { next.enableAutoPullWriteClipboard = v }
        if let v = patch.enableRemoteShowPairingCode { next.enableRemoteShowPairingCode = v }
        let wasCloudSyncEnabled = next.enableCloudSync
        if let v = patch.enableCloudSync {
            next.enableCloudSync = v
            if v && !next.cloudAllowSend && !next.cloudAllowReceive
                && patch.cloudAllowSend == nil && patch.cloudAllowReceive == nil
            {
                next.cloudAllowSend = true
                next.cloudAllowReceive = true
            }
        }
        if patch.enableCloudSync == nil && !wasCloudSyncEnabled
            && (patch.cloudAllowSend == true || patch.cloudAllowReceive == true)
        {
            next.enableCloudSync = true
            next.cloudAllowSend = patch.cloudAllowSend ?? false
            next.cloudAllowReceive = patch.cloudAllowReceive ?? false
        } else {
            if let v = patch.cloudAllowSend { next.cloudAllowSend = v }
            if let v = patch.cloudAllowReceive { next.cloudAllowReceive = v }
        }
        if let v = patch.enableCloudHistoryBackup { next.enableCloudHistoryBackup = v }
        if let v = patch.autoDownloadCloudOriginalImage { next.autoDownloadCloudOriginalImage = v }
        if let v = patch.cloudAutoUploadMaxSizeMib {
            next.cloudAutoUploadMaxSizeMib = min(max(v, 1), 100)
        }
        if let v = patch.enableSyncText { next.enableSyncText = v }
        if let v = patch.enableSyncUrl { next.enableSyncUrl = v }
        if let v = patch.enableSyncHtml { next.enableSyncHtml = v }
        if let v = patch.enableSyncRtf { next.enableSyncRtf = v }
        if let v = patch.enableSyncImage { next.enableSyncImage = v }
        if let v = patch.enableSyncFile { next.enableSyncFile = v }
        if let v = patch.enableSyncColor { next.enableSyncColor = v }
        if let v = patch.enabledSyncFileSizeLimit { next.enabledSyncFileSizeLimit = v }
        if let v = patch.maxSyncFileSizeMib { next.maxSyncFileSizeMib = v }
        if let v = patch.enableExpirationCleanup { next.enableExpirationCleanup = v }
        if let v = patch.imageCleanTimeIndex { next.imageCleanTimeIndex = v }
        if let v = patch.fileCleanTimeIndex { next.fileCleanTimeIndex = v }
        if let v = patch.textRetentionMinutes { next.textRetentionMinutes = v }
        if let v = patch.clearSystemClipboardOnExpire { next.clearSystemClipboardOnExpire = v }
        if let v = patch.enableThresholdCleanup { next.enableThresholdCleanup = v }
        if let v = patch.maxStorageMib { next.maxStorageMib = v }
        if let v = patch.cleanupPercentage { next.cleanupPercentage = v }
        if let v = patch.showTutorial { next.showTutorial = v }
        if let v = patch.lastSeenChangelogVersion {
            next.lastSeenChangelogVersion = v
            next.showChangelogBadge = !v.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                && v != next.appVersion
        }
        if let v = patch.ocrLanguage { next.ocrLanguage = v }
        if let v = patch.useManualProxy { next.useManualProxy = v }
        if let v = patch.proxyType {
            next.proxyType = v.trimmingCharacters(in: .whitespacesAndNewlines).uppercased() == "SOCKS"
                ? "SOCKS"
                : "HTTP"
        }
        if let v = patch.proxyHost {
            next.proxyHost = v.trimmingCharacters(in: .whitespacesAndNewlines)
        }
        if let v = patch.proxyPort {
            next.proxyPort = v.trimmingCharacters(in: .whitespacesAndNewlines)
        }
        if let v = patch.showGrantAccessibility { next.showGrantAccessibility = v }
        if let v = patch.showInstallCliPrompt { next.showInstallCliPrompt = v }
        if let v = patch.enableMcpServer { next.enableMcpServer = v }
        if let v = patch.mcpServerPort, v >= 1024 { next.mcpServerPort = v }
        applySnapshot(next)
    }
}
