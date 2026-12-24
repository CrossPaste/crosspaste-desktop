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
    @Published public private(set) var pluginsDirectory: String = ""
    @Published public private(set) var plugins: [PluginItemViewModel] = []
    @Published public private(set) var isReloading: Bool = false

    /// Hook invoked when an `openUrl` plugin succeeds; defaults to opening in the default browser.
    public var urlOpener: @MainActor (URL) -> Void = { url in
        NSWorkspace.shared.open(url)
    }

    private var host: AppHostProtocol?
    private let subscription = ManagedSubscription<PluginsSubscriptionHandle> { $0.cancel() }
    private var lastRevision: UInt64 = 0

    private let managementQueue = DispatchQueue(
        label: "com.crosspaste.macos.plugins.management",
        qos: .userInitiated
    )
    private let executionQueue = DispatchQueue(
        label: "com.crosspaste.macos.plugins.execution",
        qos: .userInitiated,
        attributes: .concurrent
    )

    public init(initialSnapshot: PluginListSnapshot? = nil) {
        if let initialSnapshot {
            apply(snapshot: initialSnapshot)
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

        let listener = PluginsListenerBridge { [weak self] snapshot in
            self?.apply(snapshot: snapshot)
        }
        try? subscription.attach(bridge: listener) {
            try host.subscribePlugins(listener: listener)
        }
    }

    public func detach() {
        subscription.detach()
        host = nil
        lastRevision = 0
        isReloading = false
    }

    /// Rescans the plugins directory and rechecks executable dependencies on a background queue.
    public func reload() {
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

    private func apply(snapshot: PluginListSnapshot) {
        guard snapshot.revision >= lastRevision else { return }
        lastRevision = snapshot.revision
        if !snapshot.pluginsDirectory.isEmpty {
            pluginsDirectory = snapshot.pluginsDirectory
        }
        plugins = snapshot.plugins
    }
}
