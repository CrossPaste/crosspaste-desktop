import CrossPasteCore
import CrossPasteFFI
import Foundation
import XCTest

@MainActor
final class PluginsRuntimeTests: XCTestCase {
    private func makePlugin(
        dirName: String,
        displayName: String,
        runtime: String = "process",
        isService: Bool = false,
        supportedKinds: [PasteKind],
        pasteTypes: [String] = ["text"],
        capabilities: [String] = [],
        capabilityLabels: [String] = [],
        actions: [PluginActionViewModel] = [],
        enabled: Bool = true,
        toggleable: Bool = true,
        runnable: Bool = true,
        hasErrorStatus: Bool = false,
        statusText: String = "1.0.0 · text",
        serviceStatus: ServicePluginStatus? = nil,
        hasSettingsUi: Bool = false,
        canRestart: Bool = false
    ) -> PluginItemViewModel {
        PluginItemViewModel(
            directoryPath: "/tmp/plugins/\(dirName)",
            directoryName: dirName,
            isAppBundled: false,
            id: "com.example.\(dirName)",
            version: "1.0.0",
            runtime: runtime,
            isService: isService,
            displayName: displayName,
            statusText: statusText,
            hasErrorStatus: hasErrorStatus,
            pasteTypes: pasteTypes,
            supportedKinds: supportedKinds,
            hosts: ["api.example.com"],
            capabilities: capabilities,
            capabilityLabels: capabilityLabels,
            licenseNotice: nil,
            actions: actions,
            enabled: enabled,
            toggleable: toggleable,
            runnable: runnable,
            serviceStatus: serviceStatus,
            hasSettingsUi: hasSettingsUi,
            canRestart: canRestart
        )
    }

    func testContributedMenuItemsFilterRunnableAndMatchingPasteKinds() {
        let translateActions = [
            PluginActionViewModel(id: "en", label: "English"),
            PluginActionViewModel(id: "zh-CN", label: "简体中文"),
        ]
        let snapshot = PluginListSnapshot(
            revision: 1,
            pluginsDirectory: "/tmp/plugins",
            plugins: [
                makePlugin(
                    dirName: "translate",
                    displayName: "翻译",
                    supportedKinds: [.text, .html],
                    actions: translateActions
                ),
                makePlugin(
                    dirName: "image-opt",
                    displayName: "Optimize",
                    supportedKinds: [.image]
                ),
                makePlugin(
                    dirName: "disabled",
                    displayName: "Disabled",
                    supportedKinds: [.text],
                    enabled: false,
                    runnable: false
                ),
                makePlugin(
                    dirName: "missing-deps",
                    displayName: "Needs jq",
                    supportedKinds: [.text],
                    enabled: true,
                    runnable: false,
                    hasErrorStatus: true,
                    statusText: "Missing: jq"
                ),
            ]
        )

        let store = PluginsStore(initialSnapshot: snapshot)

        let textItems = store.contributedMenuItems(for: .text)
        XCTAssertEqual(textItems.count, 1)
        XCTAssertEqual(textItems[0].directoryPath, "/tmp/plugins/translate")
        XCTAssertEqual(textItems[0].label, "翻译")
        XCTAssertEqual(textItems[0].actions.map(\.id), ["en", "zh-CN"])

        let htmlItems = store.contributedMenuItems(for: .html)
        XCTAssertEqual(htmlItems.map(\.label), ["翻译"])

        let imageItems = store.contributedMenuItems(for: .image)
        XCTAssertEqual(imageItems.map(\.label), ["Optimize"])
        XCTAssertTrue(imageItems[0].actions.isEmpty)

        XCTAssertTrue(store.contributedMenuItems(for: .url).isEmpty)
    }

    func testStoreReloadToggleAndRunOpenUrl() {
        let host = PluginsProbeHost()
        let translate = makePlugin(
            dirName: "translate",
            displayName: "Translate",
            supportedKinds: [.text],
            enabled: false,
            runnable: false
        )
        host.currentSnapshot = PluginListSnapshot(
            revision: 1,
            pluginsDirectory: "/tmp/plugins",
            plugins: [translate]
        )
        host.reloadedSnapshot = PluginListSnapshot(
            revision: 2,
            pluginsDirectory: "/tmp/plugins",
            plugins: [
                translate,
                makePlugin(
                    dirName: "open-doc",
                    displayName: "Open Docs",
                    supportedKinds: [.text],
                    enabled: true,
                    runnable: true
                ),
            ]
        )
        host.toggledSnapshot = PluginListSnapshot(
            revision: 3,
            pluginsDirectory: "/tmp/plugins",
            plugins: [
                makePlugin(
                    dirName: "translate",
                    displayName: "Translate",
                    supportedKinds: [.text],
                    enabled: true,
                    runnable: true
                ),
            ]
        )
        host.runResult = PluginRunResult(openedUrl: "https://crosspaste.com/docs")

        let store = PluginsStore()
        var openedURLs: [URL] = []
        let urlExpectation = expectation(description: "openUrl callback invoked")
        store.urlOpener = { url in
            openedURLs.append(url)
            urlExpectation.fulfill()
        }

        store.attach(host: host)
        XCTAssertEqual(store.pluginsDirectory, "/tmp/plugins")
        XCTAssertEqual(store.plugins.count, 1)

        let reloadExpectation = expectation(description: "reload applies snapshot")
        store.reload()
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.15) {
            if store.plugins.count == 2 {
                reloadExpectation.fulfill()
            }
        }
        wait(for: [reloadExpectation], timeout: 2.0)

        let approval = PluginEnableApproval(
            id: "com.example.translate",
            version: "1.0.0",
            runtime: "process",
            pasteTypes: ["text"],
            hosts: ["api.example.com"],
            capabilities: []
        )
        let toggleExpectation = expectation(description: "setEnabled applies snapshot")
        store.setEnabled(
            directoryPath: "/tmp/plugins/translate",
            enabled: true,
            approval: approval
        )
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.15) {
            if store.plugins.first?.enabled == true {
                toggleExpectation.fulfill()
            }
        }
        wait(for: [toggleExpectation], timeout: 2.0)
        XCTAssertEqual(host.lastEnabledPath, "/tmp/plugins/translate")
        XCTAssertEqual(host.lastEnabledValue, true)
        XCTAssertEqual(host.lastEnabledApproval, approval)

        store.runPlugin(directoryPath: "/tmp/plugins/translate", pasteId: 42, actionId: "zh-CN")
        wait(for: [urlExpectation], timeout: 2.0)
        XCTAssertEqual(host.lastRunPath, "/tmp/plugins/translate")
        XCTAssertEqual(host.lastRunPasteId, 42)
        XCTAssertEqual(host.lastRunActionId, "zh-CN")
        XCTAssertEqual(openedURLs.map(\.absoluteString), ["https://crosspaste.com/docs"])

        store.detach()
    }

    func testServicePluginsExcludedFromMenusAndSupportSettingsAndRestart() {
        let host = PluginsProbeHost()
        let crashedService = makePlugin(
            dirName: "daemon",
            displayName: "Daemon",
            runtime: "service",
            isService: true,
            supportedKinds: [.text],
            pasteTypes: [],
            capabilities: ["devices.read"],
            capabilityLabels: ["Read paired devices and online status"],
            enabled: true,
            runnable: true,
            hasErrorStatus: true,
            statusText: "1.0.0 · Crashed",
            serviceStatus: .crashed,
            hasSettingsUi: false,
            canRestart: true
        )
        let runningService = makePlugin(
            dirName: "daemon",
            displayName: "Daemon",
            runtime: "service",
            isService: true,
            supportedKinds: [],
            pasteTypes: [],
            capabilities: ["devices.read"],
            capabilityLabels: ["Read paired devices and online status"],
            enabled: true,
            runnable: false,
            hasErrorStatus: false,
            statusText: "1.0.0 · Running",
            serviceStatus: .running,
            hasSettingsUi: true,
            canRestart: false
        )
        host.currentSnapshot = PluginListSnapshot(
            revision: 1,
            pluginsDirectory: "/tmp/plugins",
            plugins: [crashedService]
        )
        host.restartedSnapshot = PluginListSnapshot(
            revision: 2,
            pluginsDirectory: "/tmp/plugins",
            plugins: [runningService]
        )

        let store = PluginsStore()
        store.attach(host: host)

        XCTAssertTrue(
            store.contributedMenuItems(for: .text).isEmpty,
            "service plugins must never appear in context menus"
        )

        let restartExpectation = expectation(description: "restart applies refreshed snapshot")
        store.restartServicePlugin(directoryPath: crashedService.directoryPath)
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.15) {
            if store.plugins.first?.serviceStatus == .running {
                restartExpectation.fulfill()
            }
        }
        wait(for: [restartExpectation], timeout: 2.0)
        XCTAssertEqual(host.lastRestartedPath, crashedService.directoryPath)
        XCTAssertEqual(store.plugins.first?.hasSettingsUi, true)

        let settingsExpectation = expectation(description: "openSettings dispatches to host")
        host.onOpenServicePluginSettings = { path in
            if path == crashedService.directoryPath {
                settingsExpectation.fulfill()
            }
        }
        store.openSettings(directoryPath: crashedService.directoryPath)
        wait(for: [settingsExpectation], timeout: 2.0)
        store.detach()
    }

    func testCrossMousePromoAttachBadgeNoticeDismissAndOwnedPrompt() async {
        let host = PluginsProbeHost()
        host.currentPromoSnapshot = CrossMousePromoSnapshot(
            revision: 2,
            crossmouseInstalled: false,
            crossmouseBundled: true,
            hasCrossmouseEntitlement: false,
            onlineDesktopCount: 2,
            showExtensionsBadge: true,
            showMainWindowNotice: true,
            noticeKind: .trialDiscovery,
            devicesBannerKind: .trialDiscovery,
            pluginsCardKind: .trialDiscovery,
            installUrl: "https://crosspaste.com/crossmouse"
        )
        host.viewedPluginsPageSnapshot = CrossMousePromoSnapshot(
            revision: 3,
            crossmouseInstalled: false,
            crossmouseBundled: true,
            hasCrossmouseEntitlement: false,
            onlineDesktopCount: 2,
            showExtensionsBadge: false,
            showMainWindowNotice: true,
            noticeKind: .trialDiscovery,
            devicesBannerKind: .trialDiscovery,
            pluginsCardKind: .trialDiscovery,
            installUrl: "https://crosspaste.com/crossmouse"
        )
        host.completedNoticeActionSnapshot = CrossMousePromoSnapshot(
            revision: 4,
            crossmouseInstalled: false,
            crossmouseBundled: true,
            hasCrossmouseEntitlement: false,
            onlineDesktopCount: 2,
            showExtensionsBadge: false,
            showMainWindowNotice: false,
            noticeKind: .none,
            devicesBannerKind: .trialDiscovery,
            pluginsCardKind: .trialDiscovery,
            installUrl: "https://crosspaste.com/crossmouse"
        )
        host.dismissedNoticeSnapshot = CrossMousePromoSnapshot(
            revision: 5,
            crossmouseInstalled: false,
            crossmouseBundled: true,
            hasCrossmouseEntitlement: false,
            onlineDesktopCount: 2,
            showExtensionsBadge: false,
            showMainWindowNotice: false,
            noticeKind: .none,
            devicesBannerKind: .none,
            pluginsCardKind: .trialDiscovery,
            installUrl: "https://crosspaste.com/crossmouse"
        )
        host.dismissedOwnedSnapshot = CrossMousePromoSnapshot(
            revision: 6,
            crossmouseInstalled: false,
            crossmouseBundled: true,
            hasCrossmouseEntitlement: true,
            onlineDesktopCount: 1,
            showExtensionsBadge: false,
            showMainWindowNotice: false,
            noticeKind: .none,
            devicesBannerKind: .none,
            pluginsCardKind: .ownedInstall,
            installUrl: "https://crosspaste.com/crossmouse"
        )

        let store = PluginsStore()
        var openedURLs: [URL] = []
        store.urlOpener = { url in openedURLs.append(url) }

        store.attach(host: host)
        XCTAssertTrue(store.crossMousePromo.showExtensionsBadge)
        XCTAssertTrue(store.crossMousePromo.showMainWindowNotice)
        XCTAssertEqual(store.crossMousePromo.noticeKind, .trialDiscovery)
        XCTAssertEqual(store.crossMousePromo.devicesBannerKind, .trialDiscovery)
        XCTAssertEqual(store.crossMousePromo.pluginsCardKind, .trialDiscovery)

        store.openCrossMouseInstallURL()
        XCTAssertEqual(openedURLs.map(\.absoluteString), ["https://crosspaste.com/crossmouse"])

        store.markCrossMousePluginsPageViewed()
        let viewDeadline = Date().addingTimeInterval(2.0)
        while store.crossMousePromo.revision != 3 && Date() < viewDeadline {
            try? await Task.sleep(nanoseconds: 10_000_000)
        }
        XCTAssertEqual(host.markPluginsPageViewedCallCount, 1)
        XCTAssertFalse(store.crossMousePromo.showExtensionsBadge)
        XCTAssertTrue(store.crossMousePromo.showMainWindowNotice)

        store.completeCrossMouseNoticeAction()
        let actionDeadline = Date().addingTimeInterval(2.0)
        while store.crossMousePromo.revision != 4 && Date() < actionDeadline {
            try? await Task.sleep(nanoseconds: 10_000_000)
        }
        XCTAssertEqual(host.completeNoticeActionCallCount, 1)
        XCTAssertFalse(store.crossMousePromo.showMainWindowNotice)
        XCTAssertEqual(store.crossMousePromo.noticeKind, .none)

        store.dismissCrossMouseNotice()
        let dismissDeadline = Date().addingTimeInterval(2.0)
        while store.crossMousePromo.revision != 5 && Date() < dismissDeadline {
            try? await Task.sleep(nanoseconds: 10_000_000)
        }
        XCTAssertEqual(host.dismissNoticeCallCount, 1)
        XCTAssertFalse(store.crossMousePromo.showMainWindowNotice)
        XCTAssertEqual(store.crossMousePromo.devicesBannerKind, .none)

        store.dismissCrossMouseOwnedPrompt()
        let ownedDeadline = Date().addingTimeInterval(2.0)
        while store.crossMousePromo.revision != 6 && Date() < ownedDeadline {
            try? await Task.sleep(nanoseconds: 10_000_000)
        }
        XCTAssertEqual(host.dismissOwnedPromptCallCount, 1)
        XCTAssertEqual(store.crossMousePromo.pluginsCardKind, .ownedInstall)
        store.detach()
    }

    @MainActor
    func testOfficialPluginInstallOpensConsentAndSupportsCancelAndUninstall() async {
        let host = PluginsProbeHost()
        let installedMouse = PluginItemViewModel(
            directoryPath: "/tmp/plugins/com.crosspaste.mouse",
            directoryName: "com.crosspaste.mouse",
            isAppBundled: false,
            id: "com.crosspaste.mouse",
            version: "0.1.0",
            runtime: "service",
            isService: true,
            displayName: "CrossMouse",
            statusText: "0.1.0 · Background service",
            hasErrorStatus: false,
            pasteTypes: [],
            supportedKinds: [],
            hosts: [],
            capabilities: ["devices.read", "peer.psk", "clipboard.sync", "account.read"],
            capabilityLabels: ["Devices"],
            licenseNotice: "CrossMouse commercial license",
            actions: [],
            enabled: false,
            toggleable: true,
            runnable: false,
            serviceStatus: .stopped,
            hasSettingsUi: false,
            canRestart: false
        )
        let officialView = OfficialPluginViewModel(
            pluginId: "com.crosspaste.mouse",
            displayName: "CrossMouse",
            description: "Share mouse & keyboard",
            installed: false,
            isAppBundled: false,
            storeManaged: false,
            installedDirectory: nil,
            installedVersion: nil,
            latestVersion: "0.1.0",
            hasUpdate: false,
            action: .install,
            primaryActionLabel: "Install",
            secondaryStatusText: "v0.1.0",
            installPhase: .idle,
            progressPercent: nil,
            downloadedBytes: 0,
            totalBytes: 0,
            progressText: nil,
            errorMessage: nil,
            canCancel: false,
            canUninstall: false,
            learnMoreUrl: "https://crosspaste.com/en/crossmouse"
        )
        host.currentOfficialSnapshot = OfficialPluginsSnapshot(
            revision: 2,
            checkingUpdates: false,
            plugins: [officialView]
        )
        host.installOutcome = OfficialPluginInstallOutcome(
            pluginId: "com.crosspaste.mouse",
            version: "0.1.0",
            directoryPath: installedMouse.directoryPath,
            wasUpgrade: false,
            autoEnabled: false,
            requiresEnableConsent: true,
            pluginForConsent: installedMouse
        )
        host.uninstalledSnapshot = PluginListSnapshot(
            revision: 5,
            pluginsDirectory: "/tmp/plugins",
            plugins: []
        )

        let store = PluginsStore()
        store.attach(host: host)
        XCTAssertEqual(store.crossMouseOfficialPlugin?.action, .install)

        store.performOfficialPluginPrimaryAction(officialView)
        let deadline = Date().addingTimeInterval(2.0)
        while store.pendingEnablePlugin == nil && Date() < deadline {
            try? await Task.sleep(nanoseconds: 10_000_000)
        }
        XCTAssertEqual(host.lastInstalledOfficialPluginId, "com.crosspaste.mouse")
        XCTAssertEqual(store.pendingEnablePlugin?.id, "com.crosspaste.mouse")

        store.cancelOfficialPluginInstall(pluginId: "com.crosspaste.mouse")
        let cancelDeadline = Date().addingTimeInterval(2.0)
        while host.lastCancelledOfficialPluginId == nil && Date() < cancelDeadline {
            try? await Task.sleep(nanoseconds: 10_000_000)
        }
        XCTAssertEqual(host.lastCancelledOfficialPluginId, "com.crosspaste.mouse")

        store.uninstallOfficialPlugin(pluginId: "com.crosspaste.mouse")
        let uninstallDeadline = Date().addingTimeInterval(2.0)
        while host.lastUninstalledOfficialPluginId == nil && Date() < uninstallDeadline {
            try? await Task.sleep(nanoseconds: 10_000_000)
        }
        XCTAssertEqual(host.lastUninstalledOfficialPluginId, "com.crosspaste.mouse")
        store.detach()
    }

    @MainActor
    func testActivateOrInstallCrossMouseOpensConsentWithoutDownloadingWhenAppBundled() {
        let host = PluginsProbeHost()
        let bundledMouse = PluginItemViewModel(
            directoryPath: "/Applications/CrossPaste.app/Contents/Resources/plugins/com.crosspaste.mouse",
            directoryName: "com.crosspaste.mouse",
            isAppBundled: true,
            id: "com.crosspaste.mouse",
            version: "0.1.0",
            runtime: "service",
            isService: true,
            displayName: "CrossMouse",
            statusText: "0.1.0 · Background service",
            hasErrorStatus: false,
            pasteTypes: [],
            supportedKinds: [],
            hosts: [],
            capabilities: ["devices.read", "peer.psk", "clipboard.sync", "account.read"],
            capabilityLabels: ["Devices"],
            licenseNotice: "CrossMouse is a separate commercial plugin.",
            actions: [],
            enabled: false,
            toggleable: true,
            runnable: false,
            serviceStatus: .stopped,
            hasSettingsUi: false,
            canRestart: false
        )
        let officialBundled = OfficialPluginViewModel(
            pluginId: "com.crosspaste.mouse",
            displayName: "CrossMouse",
            description: "Share mouse & keyboard",
            installed: true,
            isAppBundled: true,
            storeManaged: false,
            installedDirectory: bundledMouse.directoryPath,
            installedVersion: "0.1.0",
            latestVersion: "0.1.0",
            hasUpdate: false,
            action: .enable,
            primaryActionLabel: "Start 7-day free trial",
            secondaryStatusText: "v0.1.0 · Built-in",
            installPhase: .idle,
            progressPercent: nil,
            downloadedBytes: 0,
            totalBytes: 0,
            progressText: nil,
            errorMessage: nil,
            canCancel: false,
            canUninstall: false,
            learnMoreUrl: "https://crosspaste.com/en/crossmouse"
        )
        host.currentSnapshot = PluginListSnapshot(
            revision: 1,
            pluginsDirectory: "/tmp/plugins",
            plugins: [bundledMouse]
        )
        host.currentOfficialSnapshot = OfficialPluginsSnapshot(
            revision: 2,
            checkingUpdates: false,
            plugins: [officialBundled]
        )

        let store = PluginsStore()
        store.attach(host: host)
        store.activateOrInstallCrossMouse()

        XCTAssertNil(
            host.lastInstalledOfficialPluginId,
            "bundled disabled CrossMouse must not trigger remote download"
        )
        XCTAssertEqual(store.pendingEnablePlugin?.directoryPath, bundledMouse.directoryPath)
        XCTAssertEqual(store.pendingEnablePlugin?.isAppBundled, true)
        XCTAssertEqual(store.crossMouseOfficialPlugin?.canUninstall, false)
        store.detach()
    }
}

private final class PluginsProbeHost: AppHostProtocol, @unchecked Sendable {
    private let lock = NSLock()
    var currentSnapshot = PluginListSnapshot(revision: 1, pluginsDirectory: "/tmp/plugins", plugins: [])
    var reloadedSnapshot = PluginListSnapshot(revision: 2, pluginsDirectory: "/tmp/plugins", plugins: [])
    var toggledSnapshot = PluginListSnapshot(revision: 3, pluginsDirectory: "/tmp/plugins", plugins: [])
    var restartedSnapshot = PluginListSnapshot(revision: 4, pluginsDirectory: "/tmp/plugins", plugins: [])
    var runResult = PluginRunResult(openedUrl: nil)
    var currentPromoSnapshot = PluginsStore.defaultCrossMousePromoSnapshot()
    var viewedPluginsPageSnapshot = PluginsStore.defaultCrossMousePromoSnapshot()
    var completedNoticeActionSnapshot = PluginsStore.defaultCrossMousePromoSnapshot()
    var dismissedNoticeSnapshot = PluginsStore.defaultCrossMousePromoSnapshot()
    var dismissedOwnedSnapshot = PluginsStore.defaultCrossMousePromoSnapshot()
    var currentOfficialSnapshot = PluginsStore.defaultOfficialPluginsSnapshot()
    var installOutcome: OfficialPluginInstallOutcome?
    var uninstalledSnapshot = PluginListSnapshot(revision: 5, pluginsDirectory: "/tmp/plugins", plugins: [])

    var lastEnabledPath: String?
    var lastEnabledValue: Bool?
    var lastEnabledApproval: PluginEnableApproval?
    var lastRunPath: String?
    var lastRunPasteId: Int64?
    var lastRunActionId: String?
    var lastRestartedPath: String?
    var lastInstalledOfficialPluginId: String?
    var lastCancelledOfficialPluginId: String?
    var lastUninstalledOfficialPluginId: String?
    var markPluginsPageViewedCallCount: Int = 0
    var completeNoticeActionCallCount: Int = 0
    var dismissNoticeCallCount: Int = 0
    var dismissOwnedPromptCallCount: Int = 0
    var onOpenServicePluginSettings: (@Sendable (String) -> Void)?

    func pluginsDirectory() throws -> String { "/tmp/plugins" }
    func currentPlugins() throws -> PluginListSnapshot {
        lock.lock()
        defer { lock.unlock() }
        return currentSnapshot
    }
    func reloadPlugins() throws -> PluginListSnapshot {
        lock.lock()
        defer { lock.unlock() }
        return reloadedSnapshot
    }
    func setPluginEnabled(
        directoryPath: String,
        enabled: Bool,
        approval: PluginEnableApproval?
    ) throws -> PluginListSnapshot {
        lock.lock()
        defer { lock.unlock() }
        lastEnabledPath = directoryPath
        lastEnabledValue = enabled
        lastEnabledApproval = approval
        return toggledSnapshot
    }
    func subscribePlugins(listener: PluginsListener) throws -> PluginsSubscriptionHandle {
        throw NSError(domain: "PluginsProbeHost", code: 0)
    }
    func runPluginOnPaste(directoryPath: String, pasteId: Int64, actionId: String?) throws -> PluginRunResult {
        lock.lock()
        defer { lock.unlock() }
        lastRunPath = directoryPath
        lastRunPasteId = pasteId
        lastRunActionId = actionId
        return runResult
    }
    func openServicePluginSettings(directoryPath: String) throws {
        lock.lock()
        let callback = onOpenServicePluginSettings
        lock.unlock()
        callback?(directoryPath)
    }
    func restartServicePlugin(directoryPath: String) throws -> PluginListSnapshot {
        lock.lock()
        defer { lock.unlock() }
        lastRestartedPath = directoryPath
        return restartedSnapshot
    }
    func currentCrossmousePromo() throws -> CrossMousePromoSnapshot {
        lock.lock()
        defer { lock.unlock() }
        return currentPromoSnapshot
    }
    func markCrossmousePluginsPageViewed() throws -> CrossMousePromoSnapshot {
        lock.lock()
        defer { lock.unlock() }
        markPluginsPageViewedCallCount += 1
        return viewedPluginsPageSnapshot
    }
    func dismissCrossmouseNotice() throws -> CrossMousePromoSnapshot {
        lock.lock()
        defer { lock.unlock() }
        dismissNoticeCallCount += 1
        return dismissedNoticeSnapshot
    }
    func completeCrossmouseNoticeAction() throws -> CrossMousePromoSnapshot {
        lock.lock()
        defer { lock.unlock() }
        completeNoticeActionCallCount += 1
        return completedNoticeActionSnapshot
    }
    func dismissCrossmouseOwnedPrompt() throws -> CrossMousePromoSnapshot {
        lock.lock()
        defer { lock.unlock() }
        dismissOwnedPromptCallCount += 1
        return dismissedOwnedSnapshot
    }
    func currentOfficialPlugins() throws -> OfficialPluginsSnapshot {
        lock.lock()
        defer { lock.unlock() }
        return currentOfficialSnapshot
    }
    func refreshOfficialPlugins(force: Bool) throws -> OfficialPluginsSnapshot {
        lock.lock()
        defer { lock.unlock() }
        return currentOfficialSnapshot
    }
    func installOrUpdateOfficialPlugin(pluginId: String) throws -> OfficialPluginInstallOutcome {
        lock.lock()
        defer { lock.unlock() }
        lastInstalledOfficialPluginId = pluginId
        guard let outcome = installOutcome else {
            throw NSError(domain: "PluginsProbeHost", code: 1)
        }
        return outcome
    }
    func cancelOfficialPluginInstall(pluginId: String) throws {
        lock.lock()
        defer { lock.unlock() }
        lastCancelledOfficialPluginId = pluginId
    }
    func uninstallOfficialPlugin(
        pluginId: String,
        expectedDirectory: String?
    ) throws -> PluginListSnapshot {
        lock.lock()
        defer { lock.unlock() }
        lastUninstalledOfficialPluginId = pluginId
        return uninstalledSnapshot
    }

    // Minimal stubs for unused AppHostProtocol members
    func addDeviceManually(ip: String, port: UInt16) throws -> AddDeviceOutcome {
        throw NSError(domain: "PluginsProbeHost", code: 0)
    }
    func appInstanceId() -> String { "probe" }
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
        throw NSError(domain: "PluginsProbeHost", code: 0)
    }
    func pairingV3Reject(sessionId: String) throws -> Bool { false }
    func pairingV3RenewAcceptanceWindow() throws {}
    func pairingV3Restart(sessionId: String, peerAppInstanceId: String) throws -> PairingV3UiResult {
        throw NSError(domain: "PluginsProbeHost", code: 0)
    }
    func pairingV3Start(peerAppInstanceId: String) throws -> PairingV3UiResult {
        throw NSError(domain: "PluginsProbeHost", code: 0)
    }
    func pairingV3SubmitPin(sessionId: String, pin: String) throws -> PairingV3UiResult {
        throw NSError(domain: "PluginsProbeHost", code: 0)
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
        throw NSError(domain: "PluginsProbeHost", code: 0)
    }
    func subscribeHistory(initialQuery: HistoryQuery, listener: HistoryListener) throws -> SubscriptionHandle {
        throw NSError(domain: "PluginsProbeHost", code: 0)
    }
    func subscribeLocale(listener: LocaleListener) throws -> LocaleSubscriptionHandle {
        throw NSError(domain: "PluginsProbeHost", code: 0)
    }
    func subscribeNotifications(listener: NotificationListener) throws -> NotificationSubscriptionHandle {
        throw NSError(domain: "PluginsProbeHost", code: 0)
    }
    func subscribeSavedNotifications(listener: NotificationCenterListener) throws -> NotificationCenterSubscriptionHandle {
        throw NSError(domain: "PluginsProbeHost", code: 0)
    }
    func subscribeSettings(listener: SettingsListener) throws -> SettingsSubscriptionHandle {
        throw NSError(domain: "PluginsProbeHost", code: 0)
    }
    func currentNetworkInterfaces() throws -> NetworkInterfacesSnapshot {
        NetworkInterfacesSnapshot(revision: 1, interfaces: [])
    }
    func subscribeNetworkInterfaces(listener: NetworkInterfacesListener) throws -> NetworkInterfacesSubscriptionHandle {
        throw NSError(domain: "PluginsProbeHost", code: 0)
    }
    func currentSyncProgress() throws -> SyncProgressSnapshot {
        SyncProgressSnapshot(revision: 1, items: [])
    }
    func subscribeSyncProgress(listener: SyncProgressListener) throws -> SyncProgressSubscriptionHandle {
        throw NSError(domain: "PluginsProbeHost", code: 0)
    }
    func notifyNetworkChanged() throws {}
    func notifySystemWake() throws {}
    func subscribeShortcuts(listener: ShortcutsListener) throws -> ShortcutsSubscriptionHandle {
        throw NSError(domain: "PluginsProbeHost", code: 0)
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
    func updatePasteRichTextContent(
        pasteId: Int64,
        document: RichTextDocument,
        originalContentHash: String
    ) throws -> PasteEditOutcome { .updated }
    func updatePasteColor(
        pasteId: Int64,
        newColorArgb: Int32,
        originalColorArgb: Int32
    ) throws -> PasteEditOutcome { .updated }
    func prepareRtfTempFile(pasteId: Int64) throws -> String { "" }
    func recordExtractedText(text: String) throws -> PasteWriteOutcome? { nil }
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
