import AppKit
import CrossPasteFFI
import Foundation

/// Context menu entry contributed by one runnable plugin (matches Kotlin `PluginMenuContributor`).
public struct PluginContributedMenuItem: Equatable, Identifiable, Sendable {
    public var id: String { directoryPath }
    public let directoryPath: String
    public let label: String
    public let actions: [PluginActionViewModel]

    public init(
        directoryPath: String,
        label: String,
        actions: [PluginActionViewModel] = []
    ) {
        self.directoryPath = directoryPath
        self.label = label
        self.actions = actions
    }
}

/// Observable store for local plugins, mirroring Kotlin `PluginRepository` + `PluginMenuContributor`
/// + `ProcessPluginRunner` invocation on macOS.
@MainActor
public final class PluginsStore: ObservableObject {
    public static let crossMousePluginId = "com.crosspaste.mouse"

    @Published public private(set) var pluginsDirectory: String = ""
    @Published public private(set) var plugins: [PluginItemViewModel] = []
    @Published public private(set) var isReloading: Bool = false
    @Published public private(set) var crossMousePromo: CrossMousePromoSnapshot = PluginsStore.defaultCrossMousePromoSnapshot()
    @Published public private(set) var officialPlugins: OfficialPluginsSnapshot = PluginsStore.defaultOfficialPluginsSnapshot()
    @Published public var pendingEnablePlugin: PluginItemViewModel? = nil
    @Published public var pendingUninstallPlugin: OfficialPluginViewModel? = nil

    /// Hook invoked when an `openUrl` plugin or external learn-more link is triggered; defaults to opening in the default browser.
    public var urlOpener: @MainActor (URL) -> Void = { url in
        NSWorkspace.shared.open(url)
    }

    private var host: AppHostProtocol?
    private let subscription = ManagedSubscription<PluginsSubscriptionHandle> { $0.cancel() }
    private let promoSubscription = ManagedSubscription<CrossMousePromoSubscriptionHandle> { $0.cancel() }
    private let officialSubscription = ManagedSubscription<OfficialPluginsSubscriptionHandle> { $0.cancel() }
    private var lastRevision: UInt64 = 0
    private var lastPromoRevision: UInt64 = 0
    private var lastOfficialRevision: UInt64 = 0

    private let managementQueue = DispatchQueue(
        label: "com.crosspaste.macos.plugins.management",
        qos: .userInitiated
    )
    private let executionQueue = DispatchQueue(
        label: "com.crosspaste.macos.plugins.execution",
        qos: .userInitiated,
        attributes: .concurrent
    )

    public nonisolated static func defaultCrossMousePromoSnapshot() -> CrossMousePromoSnapshot {
        CrossMousePromoSnapshot(
            revision: 0,
            crossmouseInstalled: false,
            crossmouseBundled: false,
            hasCrossmouseEntitlement: false,
            onlineDesktopCount: 1,
            showExtensionsBadge: false,
            showMainWindowNotice: false,
            noticeKind: .none,
            devicesBannerKind: .none,
            pluginsCardKind: .none,
            installUrl: "https://crosspaste.com/en/crossmouse"
        )
    }

    public nonisolated static func defaultOfficialPluginsSnapshot() -> OfficialPluginsSnapshot {
        OfficialPluginsSnapshot(
            revision: 0,
            checkingUpdates: false,
            plugins: []
        )
    }

    public init(
        initialSnapshot: PluginListSnapshot? = nil,
        initialPromoSnapshot: CrossMousePromoSnapshot? = nil,
        initialOfficialSnapshot: OfficialPluginsSnapshot? = nil
    ) {
        if let initialSnapshot {
            apply(snapshot: initialSnapshot)
        }
        if let initialPromoSnapshot {
            applyPromo(snapshot: initialPromoSnapshot)
        }
        if let initialOfficialSnapshot {
            applyOfficial(snapshot: initialOfficialSnapshot)
        }
    }

    public func attach(host: AppHostProtocol) {
        detach()
        self.host = host

        if let dir = try? host.pluginsDirectory() {
            self.pluginsDirectory = dir
        }
        if let current = try? host.currentPlugins() {
            apply(snapshot: current)
        }
        if let currentPromo = try? host.currentCrossmousePromo() {
            applyPromo(snapshot: currentPromo)
        }
        if let currentOfficial = try? host.currentOfficialPlugins() {
            applyOfficial(snapshot: currentOfficial)
        }

        let listener = PluginsListenerBridge { [weak self] snapshot in
            self?.apply(snapshot: snapshot)
        }
        try? subscription.attach(bridge: listener) {
            try host.subscribePlugins(listener: listener)
        }

        let promoListener = CrossMousePromoListenerBridge { [weak self] snapshot in
            self?.applyPromo(snapshot: snapshot)
        }
        try? promoSubscription.attach(bridge: promoListener) {
            try host.subscribeCrossmousePromo(listener: promoListener)
        }

        let officialListener = OfficialPluginsListenerBridge { [weak self] snapshot in
            self?.applyOfficial(snapshot: snapshot)
        }
        try? officialSubscription.attach(bridge: officialListener) {
            try host.subscribeOfficialPlugins(listener: officialListener)
        }
    }

    public func detach() {
        subscription.detach()
        promoSubscription.detach()
        officialSubscription.detach()
        host = nil
        lastRevision = 0
        lastPromoRevision = 0
        lastOfficialRevision = 0
        isReloading = false
        pendingEnablePlugin = nil
        pendingUninstallPlugin = nil
    }

    /// Rescans the plugins directory, rechecks executable dependencies, and refreshes official
    /// plugin catalog metadata off the main thread.
    public func reload(refreshCatalogForce: Bool = false) {
        guard let host else { return }
        isReloading = true
        managementQueue.async { [weak self] in
            let dir = try? host.pluginsDirectory()
            let snapshot = try? host.reloadPlugins()
            Task { @MainActor [weak self] in
                guard let self else { return }
                self.isReloading = false
                if let dir, !dir.isEmpty {
                    self.pluginsDirectory = dir
                }
                if let snapshot {
                    self.apply(snapshot: snapshot)
                }
            }
        }
        refreshOfficialPlugins(force: refreshCatalogForce)
    }

    /// Returns the cached official plugin view model matching `pluginId`, if any.
    public func officialPlugin(for pluginId: String?) -> OfficialPluginViewModel? {
        guard let pluginId, !pluginId.isEmpty else { return nil }
        return officialPlugins.plugins.first { $0.pluginId == pluginId }
    }

    /// Convenience accessor for the official CrossMouse plugin view model.
    public var crossMouseOfficialPlugin: OfficialPluginViewModel? {
        officialPlugin(for: Self.crossMousePluginId)
    }

    /// Refreshes remote official plugin release metadata off the main thread.
    public func refreshOfficialPlugins(force: Bool = false) {
        guard let host else { return }
        executionQueue.async { [weak self] in
            let snapshot = try? host.refreshOfficialPlugins(force: force)
            Task { @MainActor [weak self] in
                guard let self, let snapshot else { return }
                self.applyOfficial(snapshot: snapshot)
            }
        }
    }

    /// Downloads, verifies (SHA-256), safely extracts, and atomically installs or updates an
    /// official plugin off the main thread. Automatically opens the enable-consent dialog when
    /// fresh installation or permission expansion requires user approval.
    public func installOrUpdateOfficialPlugin(pluginId: String) {
        guard let host else { return }
        executionQueue.async { [weak self] in
            let outcome = try? host.installOrUpdateOfficialPlugin(pluginId: pluginId)
            Task { @MainActor [weak self] in
                guard let self, let outcome else { return }
                if outcome.requiresEnableConsent, let plugin = outcome.pluginForConsent {
                    self.pendingEnablePlugin = plugin
                }
            }
        }
    }

    /// Cancels an active official plugin download/check without waiting behind the download task.
    public func cancelOfficialPluginInstall(pluginId: String) {
        guard let host else { return }
        executionQueue.async {
            try? host.cancelOfficialPluginInstall(pluginId: pluginId)
        }
    }

    /// Stops and removes an installed official plugin off the main thread.
    /// When `expectedDirectory` is provided, verifies after rescanning that the active copy still
    /// matches that directory before deleting files.
    public func uninstallOfficialPlugin(pluginId: String, expectedDirectory: String? = nil) {
        guard let host else { return }
        pendingUninstallPlugin = nil
        managementQueue.async { [weak self] in
            let snapshot = try? host.uninstallOfficialPlugin(
                pluginId: pluginId,
                expectedDirectory: expectedDirectory
            )
            Task { @MainActor [weak self] in
                guard let self, let snapshot else { return }
                self.apply(snapshot: snapshot)
            }
        }
    }

    /// Activates CrossMouse via the zero-download local enable-consent dialog when it is already
    /// bundled/installed and disabled, or falls back to remote one-click install/update otherwise.
    public func activateOrInstallCrossMouse() {
        if let official = crossMouseOfficialPlugin {
            performOfficialPluginPrimaryAction(official)
            return
        }
        if let bundled = plugins.first(where: {
            $0.id == Self.crossMousePluginId && !$0.enabled && $0.toggleable
        }) {
            pendingEnablePlugin = bundled
            return
        }
        installOrUpdateOfficialPlugin(pluginId: Self.crossMousePluginId)
    }

    /// Executes the primary CTA for an official plugin card (`Install`, `Update`, `Enable`,
    /// `OpenSettings`, `Restart`, or `Retry`).
    public func performOfficialPluginPrimaryAction(_ official: OfficialPluginViewModel) {
        switch official.action {
        case .install, .update, .retry:
            installOrUpdateOfficialPlugin(pluginId: official.pluginId)
        case .enable:
            let match = plugins.first {
                if let dir = official.installedDirectory, $0.directoryPath == dir {
                    return true
                }
                return $0.id == official.pluginId
            }
            if let match, match.toggleable {
                pendingEnablePlugin = match
            }
        case .openSettings:
            if let dir = official.installedDirectory {
                openSettings(directoryPath: dir)
            }
        case .restart:
            if let dir = official.installedDirectory {
                restartServicePlugin(directoryPath: dir)
            }
        case .installed, .busy, .starting, .incompatible:
            break
        }
    }

    /// Persists the enable/disable decision for `directoryPath`.
    /// Enabling passes the exact manifest fields (`approval`) shown in the confirmation dialog so
    /// a background reload cannot authorize an unreviewed version or permission set.
    public func setEnabled(
        directoryPath: String,
        enabled: Bool,
        approval: PluginEnableApproval? = nil
    ) {
        guard let host else { return }
        managementQueue.async { [weak self] in
            let snapshot = try? host.setPluginEnabled(
                directoryPath: directoryPath,
                enabled: enabled,
                approval: approval
            )
            Task { @MainActor [weak self] in
                guard let self, let snapshot else { return }
                self.apply(snapshot: snapshot)
            }
        }
    }

    /// Opens a running service plugin's own settings UI off the main thread.
    public func openSettings(directoryPath: String) {
        guard let host else { return }
        managementQueue.async {
            try? host.openServicePluginSettings(directoryPath: directoryPath)
        }
    }

    /// Restarts an enabled service plugin off the main thread and applies the refreshed snapshot.
    public func restartServicePlugin(directoryPath: String) {
        guard let host else { return }
        managementQueue.async { [weak self] in
            let snapshot = try? host.restartServicePlugin(directoryPath: directoryPath)
            Task { @MainActor [weak self] in
                guard let self, let snapshot else { return }
                self.apply(snapshot: snapshot)
            }
        }
    }

    /// Returns contributed context-menu entries for `kind`, reading only the cached plugin list
    /// (matching Kotlin `PluginMenuContributor.contribute`).
    public func contributedMenuItems(for kind: PasteKind) -> [PluginContributedMenuItem] {
        plugins.compactMap { plugin in
            guard plugin.runnable, !plugin.isService, plugin.supportedKinds.contains(kind) else {
                return nil
            }
            return PluginContributedMenuItem(
                directoryPath: plugin.directoryPath,
                label: plugin.displayName,
                actions: plugin.actions
            )
        }
    }

    /// Executes a runnable plugin on `pasteId` (with optional submenu `actionId`) off the main
    /// thread so slow plugins never block the UI, opening any `openUrl` output on the main actor.
    public func runPlugin(directoryPath: String, pasteId: Int64, actionId: String? = nil) {
        guard let host else { return }
        executionQueue.async { [weak self] in
            let result = try? host.runPluginOnPaste(
                directoryPath: directoryPath,
                pasteId: pasteId,
                actionId: actionId
            )
            guard let urlString = result?.openedUrl,
                  let url = URL(string: urlString)
            else {
                return
            }
            Task { @MainActor [weak self] in
                self?.urlOpener(url)
            }
        }
    }

    /// Marks the Plugins page as viewed once, permanently clearing the Extensions / Plugins
    /// navigation red-dot badge off the main thread.
    public func markCrossMousePluginsPageViewed() {
        guard let host else { return }
        managementQueue.async { [weak self] in
            let snapshot = try? host.markCrossmousePluginsPageViewed()
            Task { @MainActor [weak self] in
                guard let self, let snapshot else { return }
                self.applyPromo(snapshot: snapshot)
            }
        }
    }

    /// Permanently dismisses the once-in-a-lifetime Main Window top notice (and Devices banner)
    /// off the main thread.
    public func dismissCrossMouseNotice() {
        guard let host else { return }
        managementQueue.async { [weak self] in
            let snapshot = try? host.dismissCrossmouseNotice()
            Task { @MainActor [weak self] in
                guard let self, let snapshot else { return }
                self.applyPromo(snapshot: snapshot)
            }
        }
    }

    /// Completes the once-in-a-lifetime Main Window top notice when its primary CTA is clicked
    /// off the main thread.
    public func completeCrossMouseNoticeAction() {
        guard let host else { return }
        managementQueue.async { [weak self] in
            let snapshot = try? host.completeCrossmouseNoticeAction()
            Task { @MainActor [weak self] in
                guard let self, let snapshot else { return }
                self.applyPromo(snapshot: snapshot)
            }
        }
    }

    /// Dismisses the "You already own CrossMouse" utility banner in Devices view off the main thread.
    public func dismissCrossMouseOwnedPrompt() {
        guard let host else { return }
        managementQueue.async { [weak self] in
            let snapshot = try? host.dismissCrossmouseOwnedPrompt()
            Task { @MainActor [weak self] in
                guard let self, let snapshot else { return }
                self.applyPromo(snapshot: snapshot)
            }
        }
    }

    /// Opens the locale-aware CrossMouse landing/download page in the default browser.
    public func openCrossMouseInstallURL() {
        guard let url = URL(string: crossMousePromo.installUrl) else { return }
        urlOpener(url)
    }

    private func apply(snapshot: PluginListSnapshot) {
        guard snapshot.revision >= lastRevision else { return }
        lastRevision = snapshot.revision
        if !snapshot.pluginsDirectory.isEmpty {
            pluginsDirectory = snapshot.pluginsDirectory
        }
        plugins = snapshot.plugins
        if let pending = pendingEnablePlugin,
           !CrossPasteFFI.pluginConsentStillValid(
               pending: pending,
               updatedPlugins: snapshot.plugins
           )
        {
            pendingEnablePlugin = nil
        }
    }

    private func applyPromo(snapshot: CrossMousePromoSnapshot) {
        guard snapshot.revision >= lastPromoRevision else { return }
        if snapshot.revision == lastPromoRevision && crossMousePromo == snapshot {
            return
        }
        lastPromoRevision = snapshot.revision
        crossMousePromo = snapshot
    }

    private func applyOfficial(snapshot: OfficialPluginsSnapshot) {
        guard snapshot.revision >= lastOfficialRevision else { return }
        if snapshot.revision == lastOfficialRevision && officialPlugins == snapshot {
            return
        }
        lastOfficialRevision = snapshot.revision
        officialPlugins = snapshot
        if let pendingUninstall = pendingUninstallPlugin,
           !snapshot.plugins.contains(where: {
               $0.pluginId == pendingUninstall.pluginId
                   && $0.installedDirectory == pendingUninstall.installedDirectory
                   && $0.canUninstall
           })
        {
            pendingUninstallPlugin = nil
        }
    }
}
