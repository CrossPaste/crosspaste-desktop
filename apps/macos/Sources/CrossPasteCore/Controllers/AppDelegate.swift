import AppKit
import Carbon.HIToolbox
import CrossPasteFFI
import Foundation
import ImageIO

/// Action triggered by clicking the macOS menu bar status item.
public enum StatusBarClickAction: Equatable, Sendable {
    case togglePanel
    case showMenu
}

/// Pure event router for status bar clicks: primary click toggles the search window,
/// secondary click (or Control-click) opens the context menu.
public enum StatusBarClickRouter {
    public static func action(
        for eventType: NSEvent.EventType?,
        modifierFlags: NSEvent.ModifierFlags
    ) -> StatusBarClickAction {
        switch eventType {
        case .rightMouseUp, .rightMouseDown:
            return .showMenu
        case .leftMouseUp where modifierFlags.contains(.control),
             .leftMouseDown where modifierFlags.contains(.control):
            return .showMenu
        default:
            return .togglePanel
        }
    }
}

/// Loads the CrossPaste full-color macOS application icon (`AppIcon.icns` from the `.app` bundle
/// or `crosspaste_mac.png` from the app / SwiftPM resource bundle) for the Dock, app switcher,
/// and system dialogs.
public enum AppIconLoader {
    /// Maximum pixel edge when decoding the runtime application icon for unbundled dev binaries.
    /// Keeps the Dock / switcher icon crisp at 2× Retina (`128 pt` = `256 px`) without triggering
    /// multi-megabyte full-size (`1024 px`) backing snapshots.
    public static let maxPixelSize: Int = 256

    /// True when executing from a packaged `.app` bundle where macOS already resolves the Dock
    /// and switcher icon from `Info.plist` (`CFBundleIconFile`).
    public static var isBundledApp: Bool {
        Bundle.main.bundleURL.pathExtension.caseInsensitiveCompare("app") == .orderedSame
    }

    public static func loadAppIcon() -> NSImage? {
        if let url = Bundle.main.url(forResource: "AppIcon", withExtension: "icns"),
           let image = makeAppIconImage(from: url)
        {
            return image
        }
        if let url = Bundle.main.url(forResource: "crosspaste_mac", withExtension: "png"),
           let image = makeAppIconImage(from: url)
        {
            return image
        }
        if let url = Bundle.module.url(forResource: "crosspaste_mac", withExtension: "png"),
           let image = makeAppIconImage(from: url)
        {
            return image
        }
        return nil
    }

    /// Applies the full-color application icon for unbundled SwiftPM executables.
    ///
    /// Bundled `.app` runs skip assigning `NSApp.applicationIconImage` because macOS already loads
    /// `AppIcon.icns` from `Info.plist`; overriding `applicationIconImage` on macOS 26+ forces
    /// `NSApplication._updateIconImageFromOriginal` to allocate a persistent 32 MB `CG Image`
    /// backing store and a ~340 MB transient graphics peak.
    @MainActor
    public static func applyApplicationIcon(to app: NSApplication? = nil) {
        guard !isBundledApp else { return }
        guard let targetApp = app ?? NSApp, let icon = loadAppIcon() else { return }
        targetApp.applicationIconImage = icon
    }

    private static func makeAppIconImage(from url: URL) -> NSImage? {
        if let source = CGImageSourceCreateWithURL(url as CFURL, nil) {
            let options: [CFString: Any] = [
                kCGImageSourceCreateThumbnailFromImageAlways: true,
                kCGImageSourceShouldCacheImmediately: false,
                kCGImageSourceCreateThumbnailWithTransform: true,
                kCGImageSourceThumbnailMaxPixelSize: maxPixelSize,
            ]
            if let cgImage = CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary) {
                let pointEdge = CGFloat(max(cgImage.width, cgImage.height)) / 2.0
                let image = NSImage(
                    cgImage: cgImage,
                    size: NSSize(width: max(pointEdge, 1), height: max(pointEdge, 1))
                )
                image.isTemplate = false
                image.accessibilityDescription = "CrossPaste"
                return image
            }
        }
        guard let image = NSImage(contentsOf: url), image.isValid else {
            return nil
        }
        image.isTemplate = false
        image.accessibilityDescription = "CrossPaste"
        return image
    }
}

/// Loads the CrossPaste monochrome menu bar template icon from the app or SwiftPM resource bundle.
public enum TrayIconLoader {
    public static let iconPointSize = NSSize(width: 18, height: 18)
    /// Maximum decoded pixel edge (`4×` of `18 pt`) so a high-resolution source asset (e.g.
    /// `1602×1602` PNG) decodes to ~20 KB instead of ~10 MB in ImageIO.
    public static let maxPixelSize: Int = 72

    public static func loadMenuBarIcon() -> NSImage? {
        if let url = Bundle.main.url(forResource: "crosspaste_mac_tray", withExtension: "png"),
           let image = makeTemplateImage(from: url)
        {
            return image
        }
        if let url = Bundle.module.url(forResource: "crosspaste_mac_tray", withExtension: "png"),
           let image = makeTemplateImage(from: url)
        {
            return image
        }
        let fallback = NSImage(systemSymbolName: "doc.on.clipboard", accessibilityDescription: "CrossPaste")
        fallback?.isTemplate = true
        return fallback
    }

    private static func makeTemplateImage(from url: URL) -> NSImage? {
        if let source = CGImageSourceCreateWithURL(url as CFURL, nil) {
            let options: [CFString: Any] = [
                kCGImageSourceCreateThumbnailFromImageAlways: true,
                kCGImageSourceShouldCacheImmediately: true,
                kCGImageSourceCreateThumbnailWithTransform: true,
                kCGImageSourceThumbnailMaxPixelSize: maxPixelSize,
            ]
            if let cgImage = CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary) {
                let image = NSImage(cgImage: cgImage, size: iconPointSize)
                image.isTemplate = true
                image.accessibilityDescription = "CrossPaste"
                return image
            }
        }
        guard let image = NSImage(contentsOf: url) else {
            return nil
        }
        image.size = iconPointSize
        image.isTemplate = true
        image.accessibilityDescription = "CrossPaste"
        return image
    }
}

@MainActor
public final class AppDelegate: NSObject, NSApplicationDelegate, NSMenuDelegate, NSMenuItemValidation {
    private let launchOptions: LaunchOptions
    private var launchedAsLoginItem = false
    private let lifecycle: AppLifecycleController
    private let localeStore: LocaleStore
    private let settingsStore: SettingsStore
    private let shortcutsStore: ShortcutsStore
    private let devicesStore: DevicesStore
    private let accountStore: AccountStore
    private let storageStore: StorageStore
    private let notificationStore: NotificationStore
    private let updateStore: UpdateCheckStore
    private let pluginsStore: PluginsStore
    private let store: HistoryStore
    private let panelController: FloatingPanelController
    private let mainWindowController: MainWindowController
    private let pastePanelController: PastePanelWindowController
    private let fallbackHUD: FallbackHUD
    private let networkMonitor = MacOSNetworkStateMonitor()
    private let accessibilityPermissionChecker: AccessibilityPermissionChecking = SystemAccessibilityChecker()
    private let pasteKeystrokeDispatcher: PasteKeystrokeDispatching = SystemPasteKeystrokeDispatcher()
    private let dropIngestQueue = DispatchQueue(
        label: "com.crosspaste.macos.drop-ingest",
        qos: .userInitiated
    )
    private var isShortcutPasteInFlight = false
    private var firstLaunchCompleted = false
    private var hotKeyManager: GlobalHotKeyManager?
    private var localHideWindowMonitor: Any?
    private var globalHideWindowMonitor: Any?
    private var mainMenuController: MainMenuController?
    private var statusItem: NSStatusItem?
    private var statusMenu: NSMenu?
    private var trayMenuItemsByEntry: [TrayMenuEntry: NSMenuItem] = [:]
    private var signalSources: [DispatchSourceSignal] = []
    private let perfRunner = PerfScenarioRunner.fromEnvironment()

    public init(launchOptions: LaunchOptions) {
        self.launchOptions = launchOptions
        self.lifecycle = AppLifecycleController()
        let localeStore = LocaleStore()
        self.localeStore = localeStore
        self.settingsStore = SettingsStore(localeStore: localeStore)
        self.shortcutsStore = ShortcutsStore(localeStore: localeStore)
        self.devicesStore = DevicesStore()
        self.accountStore = AccountStore(localeStore: localeStore)
        self.storageStore = StorageStore()
        self.notificationStore = NotificationStore()
        self.updateStore = UpdateCheckStore()
        self.pluginsStore = PluginsStore()
        self.store = HistoryStore(localeStore: localeStore)
        self.panelController = FloatingPanelController(
            store: store,
            lifecycle: lifecycle,
            notificationStore: notificationStore,
            pluginsStore: pluginsStore
        )
        self.mainWindowController = MainWindowController(
            localeStore: localeStore,
            settingsStore: settingsStore,
            shortcutsStore: shortcutsStore,
            devicesStore: devicesStore,
            accountStore: accountStore,
            storageStore: storageStore,
            notificationStore: notificationStore,
            updateStore: updateStore,
            pluginsStore: pluginsStore,
            lifecycle: lifecycle
        )
        self.pastePanelController = PastePanelWindowController(
            lifecycle: lifecycle,
            localeStore: localeStore,
            notificationStore: notificationStore
        )
        self.fallbackHUD = FallbackHUD()
        super.init()
        self.localeStore.onLocaleChanged = { [weak self] _ in
            self?.refreshLocalizedMenuTitles()
            self?.store.refreshRelativeTimes()
            self?.notificationStore.refreshSavedNotificationsLocalizationAndTimes()
        }
        self.settingsStore.onSettingsChanged = { [weak self] next in
            self?.panelController.updateConfiguredHeight(CGFloat(next.searchWindowHeight))
            self?.panelController.updateSearchWindowAnimation(next.enableSearchWindowAnimation)
            self?.store.updateUIFontURI(next.font)
            self?.panelController.updateUIFontFamily(CrossPasteFontResolver.familyName(fromURI: next.font))
            self?.store.updateThemeMode(next.themeMode)
            self?.store.updateOCRLanguageConfig(next.ocrLanguage)
            self?.panelController.updateThemeMode(next.themeMode)
            self?.panelController.updateShowTutorialButton(
                FirstLaunchHandler.shouldShowTutorialButton(
                    firstLaunchCompleted: self?.firstLaunchCompleted ?? false,
                    showTutorialConfig: next.showTutorial
                )
            )
            self?.mainWindowController.refreshDockPolicy()
            self?.pastePanelController.applySettings(
                showButton: next.showPastePanelButton,
                buttonSize: next.pastePanelButtonSize,
                themeMode: next.themeMode,
                fontURI: next.font
            )
            self?.updateStore.applySettings(next)
        }
        self.updateStore.onRequestShowMainWindowForUpdate = { [weak self] in
            guard let self else { return }
            self.panelController.hidePanel(restoreFocus: false)
            if !self.mainWindowController.isVisible {
                self.mainWindowController.show()
            }
        }
        self.updateStore.onUserCheckUpToDate = { [weak self] message in
            guard let self, !self.mainWindowController.isVisible else { return }
            self.fallbackHUD.show(message: message)
        }
        self.devicesStore.onRequestShowMainWindow = { [weak self] in
            self?.panelController.hidePanel(restoreFocus: false)
            self?.mainWindowController.show(trigger: .system)
        }
        self.panelController.onOpenSettings = { [weak self] in
            self?.mainWindowController.show(route: .settings)
        }
        self.panelController.onOpenTutorial = { [weak self] in
            self?.openTutorialAndDismiss()
        }
        self.mainWindowController.onOpenTutorial = { [weak self] in
            self?.openTutorialAndDismiss()
        }
        self.mainWindowController.onPreviewSearchWindowHeight = { [weak self] height in
            self?.panelController.showHeightPreview(height: height)
        }
        self.mainWindowController.onEndSearchWindowHeightPreview = { [weak self] in
            guard let self else { return }
            self.panelController.hideHeightPreview(
                restoringHeight: CGFloat(self.settingsStore.snapshot.searchWindowHeight)
            )
        }
        self.mainWindowController.onDropPastePayload = { [weak self] payload in
            self?.handleDroppedPastePayload(payload)
        }
        self.notificationStore.isSoundEnabled = { [weak self] in
            self?.settingsStore.snapshot.enableSoundEffect ?? false
        }
        self.notificationStore.isInAppOverlayVisible = { [weak self] in
            guard let self else { return false }
            return self.mainWindowController.isVisible
                || self.panelController.isVisible
                || self.pastePanelController.isPanelVisible
        }
        self.mainWindowController.onQuitApplication = { [weak self] in
            self?.quitApplication()
        }
        self.storageStore.onRequestRelaunchAfterMigration = { [weak self] in
            self?.relaunchApplicationAfterMigration()
        }
        self.storageStore.onRecoverAfterMigrationFailure = { [weak self] errorMessage in
            self?.recoverFromMigrationFailure(errorMessage: errorMessage)
        }
        self.pastePanelController.onShowMainWindow = { [weak self] in
            self?.panelController.hidePanel(restoreFocus: false)
            self?.mainWindowController.show()
        }
        self.pastePanelController.onOpenSettings = { [weak self] in
            self?.panelController.hidePanel(restoreFocus: false)
            self?.mainWindowController.show(route: .settings)
        }
        self.pastePanelController.onOpenShortcutKeys = { [weak self] in
            self?.panelController.hidePanel(restoreFocus: false)
            self?.mainWindowController.show(route: .shortcutKeys)
        }
        self.pastePanelController.onHideButtonRequested = { [weak self] in
            self?.settingsStore.update(SettingsPatch(showPastePanelButton: false))
        }
        self.pastePanelController.isQuitEnabled = { [weak self] in
            !(self?.storageStore.isMigrating ?? false)
        }
        self.pastePanelController.onQuitApplication = { [weak self] in
            self?.quitApplication()
        }
        self.shortcutsStore.onShortcutsChanged = { [weak self] next in
            guard let self else { return }
            self.hotKeyManager?.apply(snapshot: next, catalog: self.shortcutsStore.keyCatalog)
        }
        self.shortcutsStore.onEditingModeChanged = { [weak self] isEditing in
            self?.hotKeyManager?.setSuspended(isEditing)
        }
        self.panelController.isEscapeHideEnabled = { [weak self] in
            guard let self else { return true }
            let hideKeys = self.shortcutsStore.keys(for: .hideWindow)
            return hideKeys.count == 1 && hideKeys[0].code == MacShortcutKeyMapper.vcEscape
        }
        let pasteShortcutProvider: () -> (keyCode: CGKeyCode, flags: CGEventFlags, display: String) = {
            [weak self] in
            guard let self else {
                return (keyCode: CGKeyCode(kVK_ANSI_V), flags: .maskCommand, display: "⌘V")
            }
            let pasteKeys = self.shortcutsStore.keys(for: .paste)
            let spec = MacShortcutKeyMapper.cgEventSpec(for: pasteKeys)
                ?? (keyCode: CGKeyCode(kVK_ANSI_V), flags: .maskCommand)
            return (
                keyCode: spec.keyCode,
                flags: spec.flags,
                display: self.shortcutsStore.pasteShortcutDisplayString
            )
        }
        let suppressPasteHotKeys: () -> Void = { [weak self] in
            self?.hotKeyManager?.suppressTemporarily(for: 0.25)
        }
        self.panelController.pasteShortcutProvider = pasteShortcutProvider
        self.panelController.onBeforeSendPasteKeystroke = suppressPasteHotKeys
        self.pastePanelController.store.pasteShortcutProvider = pasteShortcutProvider
        self.pastePanelController.store.onBeforeSendPasteKeystroke = suppressPasteHotKeys
    }

    private var effectiveStartMinimized: Bool {
        launchOptions.startMinimized || launchedAsLoginItem
    }

    public func applicationDidFinishLaunching(_ notification: Notification) {
        launchedAsLoginItem = LaunchOptions.isLaunchedAsLoginItem()
        AppIconLoader.applyApplicationIcon()
        setupSignalHandlers()
        setupMainMenu()
        setupStatusBarItem()
        setupHotKey()

        lifecycle.start { [weak self] state in
            self?.handleStartupState(state)
        }
    }

    public func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        storageStore.isMigrating ? .terminateCancel : .terminateNow
    }

    public func applicationWillTerminate(_ notification: Notification) {
        ShellLogger.info("AppDelegate", "Application terminating; shutting down macOS shell and host")
        updateStore.stopPeriodicChecks()
        networkMonitor.stop()
        removeHideWindowMonitors()
        hotKeyManager?.unregisterAll()
        pastePanelController.shutdown()
        mainWindowController.hide()
        panelController.hidePanel(restoreFocus: false)
        notificationStore.detach()
        pluginsStore.detach()
        storageStore.detach()
        accountStore.detach()
        devicesStore.detach()
        shortcutsStore.detach()
        settingsStore.detach()
        localeStore.detach()
        lifecycle.shutdownSynchronously()
    }

    private func handleStartupState(_ state: HostLifecycleState) {
        switch state {
        case let .running(syncStatus, appInstanceId):
            let isFirstLaunch = lifecycle.activeHost?.isFirstLaunch() ?? false
            ShellLogger.info(
                "AppDelegate",
                "Host running (appInstanceId=\(appInstanceId), firstLaunch=\(isFirstLaunch), startMinimized=\(launchOptions.startMinimized), loginItem=\(launchedAsLoginItem), syncStatus=\(syncStatus))"
            )
            attachStoresToActiveHost(syncStatus: syncStatus)
            perfRunner?.onHostReady(
                firstLaunch: isFirstLaunch,
                panelController: panelController,
                store: store
            )
            if !effectiveStartMinimized {
                FirstLaunchHandler.handleFirstLaunch(
                    firstLaunch: isFirstLaunch,
                    firstLaunchCompleted: firstLaunchCompleted,
                    showMainWindow: {
                        self.mainWindowController.show(trigger: .system)
                    },
                    markFirstLaunchCompleted: {
                        self.markFirstLaunchCompleted()
                    }
                )
            }

        case let .alreadyRunning(runningPid):
            let message = AppLifecycleController.describe(.AlreadyRunning(runningPid: runningPid))
            ShellLogger.info("AppDelegate", "Exiting duplicate instance: \(message)")
            fputs("CrossPaste: \(message)\n", stderr)
            if !effectiveStartMinimized {
                showDiagnosticAlert(title: "CrossPaste Is Already Running", message: message)
            }
            NSApp.terminate(nil)

        case let .failed(message):
            ShellLogger.error("AppDelegate", "Startup failed: \(message)")
            let crashLogPath = ShellLogger.recordCrashLog("macOS startup failed: \(message)")
            fputs("CrossPaste startup failed: \(message)\n", stderr)
            let alertMessage = if let crashLogPath {
                "\(message)\n\nDetails were written to:\n\(crashLogPath)"
            } else {
                message
            }
            showDiagnosticAlert(title: "CrossPaste Failed to Start", message: alertMessage)
            NSApp.terminate(nil)

        case .idle, .starting, .stopped:
            break
        }
    }

    private func attachStoresToActiveHost(syncStatus: SyncStatus) {
        if let host = lifecycle.activeHost {
            localeStore.attach(host: host)
            settingsStore.attach(host: host)
            shortcutsStore.attach(host: host)
            notificationStore.attach(host: host)
            pluginsStore.attach(host: host)
            devicesStore.attach(host: host)
            accountStore.attach(host: host)
            storageStore.attach(
                host: host,
                defaultMaxSyncFileSizeMib: Int(settingsStore.snapshot.maxSyncFileSizeMib)
            )
            networkMonitor.start(
                onNetworkChange: { [weak host] in
                    try? host?.notifyNetworkChanged()
                },
                onSystemWake: { [weak host] in
                    try? host?.notifySystemWake()
                }
            )
        }
        hotKeyManager?.apply(
            snapshot: shortcutsStore.snapshot,
            catalog: shortcutsStore.keyCatalog
        )
        let currentSettings = settingsStore.snapshot
        settingsStore.seedChangelogVersionIfNeeded()
        store.updateThemeMode(currentSettings.themeMode)
        store.updateOCRLanguageConfig(currentSettings.ocrLanguage)
        panelController.updateThemeMode(currentSettings.themeMode)
        panelController.updateShowTutorialButton(
            FirstLaunchHandler.shouldShowTutorialButton(
                firstLaunchCompleted: firstLaunchCompleted,
                showTutorialConfig: currentSettings.showTutorial
            )
        )
        store.updateUIFontURI(currentSettings.font)
        panelController.updateUIFontFamily(CrossPasteFontResolver.familyName(fromURI: currentSettings.font))
        store.updateSyncStatus(syncStatus)
        pastePanelController.applySettings(
            showButton: currentSettings.showPastePanelButton,
            buttonSize: currentSettings.pastePanelButtonSize,
            themeMode: currentSettings.themeMode,
            fontURI: currentSettings.font
        )
        updateStore.applySettings(currentSettings)
        updateStore.startPeriodicChecks(
            settingsProvider: { [weak self] in
                self?.settingsStore.snapshot ?? SettingsStore.defaultSnapshot()
            },
            localeStore: localeStore,
            notificationStore: notificationStore
        )
        refreshLocalizedMenuTitles()
    }

    private func recoverFromMigrationFailure(errorMessage: String) {
        ShellLogger.warn("AppDelegate", "Recovering host after storage migration failure: \(errorMessage)")
        networkMonitor.stop()
        panelController.hidePanel(restoreFocus: false)
        notificationStore.detach()
        pluginsStore.detach()
        storageStore.detach()
        accountStore.detach()
        devicesStore.detach()
        shortcutsStore.detach()
        settingsStore.detach()
        localeStore.detach()

        lifecycle.restart { [weak self] state in
            guard let self else { return }
            switch state {
            case let .running(syncStatus, _):
                self.attachStoresToActiveHost(syncStatus: syncStatus)
                self.storageStore.refreshStatistics()
                self.notificationStore.pushLocal(
                    title: errorMessage,
                    messageType: .error,
                    durationMs: nil
                )
            default:
                self.handleStartupState(state)
            }
        }
    }

    private func setupStatusBarItem() {
        let item = NSStatusBar.system.statusItem(withLength: NSStatusItem.squareLength)
        if let button = item.button {
            button.image = TrayIconLoader.loadMenuBarIcon()
            button.toolTip = "CrossPaste"
            button.target = self
            button.action = #selector(handleStatusItemClick(_:))
            button.sendAction(on: [.leftMouseUp, .rightMouseUp])
        }

        let menu = NSMenu()
        menu.delegate = self
        var itemsByEntry: [TrayMenuEntry: NSMenuItem] = [:]

        for entry in TrayMenuEntry.macOSOrderedEntries {
            switch entry {
            case .separator:
                menu.addItem(.separator())
            case .devices:
                let menuItem = makeTrayMenuItem(
                    key: "devices",
                    action: #selector(openMainWindowDevices)
                )
                menu.addItem(menuItem)
                itemsByEntry[entry] = menuItem
            case .settings:
                let menuItem = makeTrayMenuItem(
                    key: "settings",
                    action: #selector(openMainWindowSettings),
                    keyEquivalent: ","
                )
                menu.addItem(menuItem)
                itemsByEntry[entry] = menuItem
            case .extension:
                let menuItem = makeTrayMenuItem(
                    key: "extension",
                    action: #selector(openMainWindowExtension)
                )
                menu.addItem(menuItem)
                itemsByEntry[entry] = menuItem
            case .shortcutKeys:
                let menuItem = makeTrayMenuItem(
                    key: "shortcut_keys",
                    action: #selector(openMainWindowShortcutKeys)
                )
                menu.addItem(menuItem)
                itemsByEntry[entry] = menuItem
            case .about:
                let menuItem = makeTrayMenuItem(
                    key: "about",
                    action: #selector(openMainWindowAbout)
                )
                menu.addItem(menuItem)
                itemsByEntry[entry] = menuItem
            case .checkForUpdates:
                let menuItem = makeTrayMenuItem(
                    key: "check_for_updates",
                    action: #selector(openCheckForUpdates)
                )
                menu.addItem(menuItem)
                itemsByEntry[entry] = menuItem
            case .faq:
                let menuItem = makeTrayMenuItem(
                    key: "faq",
                    action: #selector(openFaq)
                )
                menu.addItem(menuItem)
                itemsByEntry[entry] = menuItem
            case .quit:
                let menuItem = makeTrayMenuItem(
                    key: "quit",
                    action: #selector(quitApplication),
                    keyEquivalent: "q"
                )
                menu.addItem(menuItem)
                itemsByEntry[entry] = menuItem
            }
        }

        self.trayMenuItemsByEntry = itemsByEntry
        self.statusMenu = menu
        self.statusItem = item
        self.panelController.statusItemScreenFrameProvider = { [weak item] in
            item?.button?.window?.frame
        }
    }

    private func makeTrayMenuItem(
        key: String,
        action: Selector,
        keyEquivalent: String = ""
    ) -> NSMenuItem {
        let menuItem = NSMenuItem(
            title: localeStore.t(key),
            action: action,
            keyEquivalent: keyEquivalent
        )
        menuItem.target = self
        return menuItem
    }

    private func setupMainMenu() {
        let controller = MainMenuController(
            localeStore: localeStore,
            actions: MainMenuActions(
                target: self,
                about: #selector(openMainWindowAbout),
                devices: #selector(openMainWindowDevices),
                pairingCode: #selector(openMainWindowPairingCode),
                settings: #selector(openMainWindowSettings),
                extensions: #selector(openMainWindowExtension),
                importData: #selector(openMainWindowImport),
                exportData: #selector(openMainWindowExport),
                shortcutKeys: #selector(openMainWindowShortcutKeys),
                checkForUpdates: #selector(openCheckForUpdates),
                faq: #selector(openFaq),
                quit: #selector(quitApplication)
            )
        )
        self.mainMenuController = controller
        NSApp.mainMenu = controller.mainMenu
    }

    private func refreshLocalizedMenuTitles() {
        for (entry, menuItem) in trayMenuItemsByEntry {
            if let key = entry.localizationKey {
                menuItem.title = localeStore.t(key)
            }
        }
        statusMenu?.userInterfaceLayoutDirection = localeStore.appKitLayoutDirection
        mainMenuController?.refreshLocalization(localeStore: localeStore)
    }

    public func menuDidClose(_ menu: NSMenu) {
        if menu === statusMenu {
            statusItem?.menu = nil
        }
    }

    public func validateMenuItem(_ menuItem: NSMenuItem) -> Bool {
        if menuItem.action == #selector(quitApplication) {
            return !storageStore.isMigrating
        }
        return true
    }

    @objc private func handleStatusItemClick(_ sender: Any?) {
        let event = NSApp.currentEvent
        let action = StatusBarClickRouter.action(
            for: event?.type,
            modifierFlags: event?.modifierFlags ?? []
        )
        switch action {
        case .togglePanel:
            // Mirror Kotlin `TrayView.kt`: hide Main Window first on macOS before toggling Search.
            mainWindowController.hide()
            panelController.togglePanel()
        case .showMenu:
            panelController.hidePanel(restoreFocus: false)
            guard let statusItem, let statusMenu else { return }
            statusItem.menu = statusMenu
            statusItem.button?.performClick(nil)
            // Ensure menu is cleared if performClick did not present synchronously.
            if statusItem.menu === statusMenu {
                statusItem.menu = nil
            }
        }
    }

    private func setupHotKey() {
        let manager = GlobalHotKeyManager { [weak self] action in
            Task { @MainActor [weak self] in
                self?.handleGlobalShortcutAction(action)
            }
        }
        manager.onFailedActionsChanged = { [weak self] failed in
            self?.shortcutsStore.setRegistrationFailedActions(failed)
        }
        manager.apply(snapshot: shortcutsStore.snapshot, catalog: shortcutsStore.keyCatalog)
        self.hotKeyManager = manager
        installHideWindowMonitors()
    }

    private func installHideWindowMonitors() {
        removeHideWindowMonitors()

        localHideWindowMonitor = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { [weak self] event in
            guard let self else { return event }
            guard self.shortcutsStore.activeEditingAction == nil,
                  let hideBinding = self.shortcutsStore.binding(for: .hideWindow),
                  MacShortcutKeyMapper.matchesEvent(
                    binding: hideBinding,
                    keyCode: event.keyCode,
                    modifierFlags: event.modifierFlags,
                    catalog: self.shortcutsStore.keyCatalog
                  )
            else {
                return event
            }

            // Let FloatingPanelController own bare Escape when the Search Window is key so inline
            // editing, IME composition, bubble editor, type menu, and detail sheets dismiss cleanly.
            let isBareEscape = hideBinding.keys.count == 1
                && hideBinding.keys[0].code == MacShortcutKeyMapper.vcEscape
            if self.panelController.isVisible && self.panelController.isKeyWindow && isBareEscape {
                return event
            }

            // Do not dismiss Main Window while an OS sheet/modal overlay or IME composition is active.
            if self.mainWindowController.isKeyWindow {
                let hasHigherPriorityModal = self.devicesStore.activeDialog != nil
                    || self.devicesStore.snapshot.unverifiedDevice != nil
                    || self.accountStore.isSignInModalVisible
                    || self.accountStore.snapshot.removedFromAccount
                    || self.shortcutsStore.activeEditingAction != nil
                    || self.storageStore.isMigrating
                    || self.updateStore.showUpdateDialog
                let hasBlockingModal = hasHigherPriorityModal
                    || self.shortcutsStore.showGrantAccessibilityDialog
                if self.mainWindowController.hasAttachedSheet
                    || hasBlockingModal
                    || self.settingsStore.isShowingInstallCliPrompt(hasBlockingModal: hasBlockingModal)
                {
                    return event
                }
                if let textView = NSApp.keyWindow?.firstResponder as? NSTextView,
                   textView.hasMarkedText()
                {
                    return event
                }
            }

            if self.panelController.isVisible
                || self.mainWindowController.isVisible
                || self.pastePanelController.isPanelVisible
            {
                self.handleGlobalShortcutAction(.hideWindow)
                return nil
            }
            return event
        }

        // Passive global observer (never swallows events in other apps): allows `hide_window` to
        // close non-activating CrossPaste windows (Quick Paste Panel / Search / Main) even when
        // another application holds focus.
        globalHideWindowMonitor = NSEvent.addGlobalMonitorForEvents(matching: .keyDown) { [weak self] event in
            let keyCode = event.keyCode
            let modifiers = event.modifierFlags
            Task { @MainActor [weak self] in
                guard let self,
                      self.shortcutsStore.activeEditingAction == nil,
                      self.panelController.isVisible
                        || self.mainWindowController.isVisible
                        || self.pastePanelController.isPanelVisible,
                      let hideBinding = self.shortcutsStore.binding(for: .hideWindow),
                      MacShortcutKeyMapper.matchesEvent(
                        binding: hideBinding,
                        keyCode: keyCode,
                        modifierFlags: modifiers,
                        catalog: self.shortcutsStore.keyCatalog
                      )
                else {
                    return
                }
                self.handleGlobalShortcutAction(.hideWindow)
            }
        }
    }

    private func removeHideWindowMonitors() {
        if let localHideWindowMonitor {
            NSEvent.removeMonitor(localHideWindowMonitor)
            self.localHideWindowMonitor = nil
        }
        if let globalHideWindowMonitor {
            NSEvent.removeMonitor(globalHideWindowMonitor)
            self.globalHideWindowMonitor = nil
        }
    }

    /// Executes any of the 10 user-configurable global shortcut actions, mirroring Kotlin
    /// `DesktopShortKeysAction.kt` 1:1.
    private func handleGlobalShortcutAction(_ action: ShortcutAction) {
        switch action {
        case .paste:
            break

        case .showMain:
            panelController.hidePanel(restoreFocus: false)
            mainWindowController.show()

        case .showSearch:
            panelController.togglePanel()

        case .showPastePanel:
            if pastePanelController.revealButtonIfSuppressed() {
                return
            }
            settingsStore.update(
                SettingsPatch(showPastePanelButton: !settingsStore.snapshot.showPastePanelButton)
            )

        case .hideWindow:
            if panelController.dismissTypeMenuIfOpen() {
                return
            }
            if panelController.dismissActiveOverlayIfOpen() {
                return
            }
            if mainWindowController.isVisible && !mainWindowController.hasAttachedSheet {
                mainWindowController.hide()
            }
            if panelController.isVisible {
                panelController.hidePanel(restoreFocus: true)
            }
            if pastePanelController.isPanelVisible {
                pastePanelController.hidePanel()
            }

        case .togglePasteboardMonitoring:
            let nextEnabled = !settingsStore.snapshot.enablePasteboardListening
            if settingsStore.update(SettingsPatch(enablePasteboardListening: nextEnabled)),
               settingsStore.snapshot.enableSoundEffect
            {
                PasteboardSoundPlayer.playToggleListening(enabled: nextEnabled)
            }

        case .toggleEncrypt:
            settingsStore.update(
                SettingsPatch(enableEncryptSync: !settingsStore.snapshot.enableEncryptSync)
            )

        case .pastePlainText:
            performGlobalShortcutPaste(kind: .plainText)

        case .pastePrimaryType:
            performGlobalShortcutPaste(kind: .primaryType)

        case .pasteLocalLast:
            performGlobalShortcutPaste(kind: .localLast)

        case .pasteRemoteLast:
            performGlobalShortcutPaste(kind: .remoteLast)
        }
    }

    private func performGlobalShortcutPaste(kind: ShortcutPasteKind) {
        guard !isShortcutPasteInFlight, let host = lifecycle.activeHost else {
            return
        }
        isShortcutPasteInFlight = true
        let pasteKeys = shortcutsStore.keys(for: .paste)
        let pasteSpec = MacShortcutKeyMapper.cgEventSpec(for: pasteKeys)
            ?? (keyCode: CGKeyCode(kVK_ANSI_V), flags: .maskCommand)

        PasteActionController.executeGlobalShortcutPaste(
            kind: kind,
            host: host,
            pasteSpec: pasteSpec,
            permissionChecker: accessibilityPermissionChecker,
            keystrokeDispatcher: pasteKeystrokeDispatcher,
            onBeforeSendKeystroke: { [weak self] in
                self?.hotKeyManager?.suppressTemporarily(for: 0.25)
            },
            onComplete: { [weak self] result in
                guard let self else { return }
                self.isShortcutPasteInFlight = false
                switch result {
                case .noOp, .pastedAutomatically:
                    break
                case .copiedManualPasteRequired:
                    let shortcut = self.shortcutsStore.pasteShortcutDisplayString
                    let message = self.localeStore.t(
                        "paste_manually_required",
                        ["shortcut": shortcut]
                    )
                    self.fallbackHUD.show(message: message)
                case .failed:
                    let message = self.localeStore.t("copy_failed")
                    self.fallbackHUD.show(message: message)
                }
            }
        )
    }

    private func setupSignalHandlers() {
        for sig in [SIGINT, SIGTERM] {
            signal(sig, SIG_IGN)
            let source = DispatchSource.makeSignalSource(signal: sig, queue: .main)
            source.setEventHandler {
                NSApp.terminate(nil)
            }
            source.resume()
            signalSources.append(source)
        }
    }

    private func showDiagnosticAlert(title: String, message: String) {
        let alert = NSAlert()
        alert.alertStyle = .warning
        alert.messageText = title
        alert.informativeText = message
        alert.addButton(withTitle: "OK")
        NSApp.activate(ignoringOtherApps: true)
        alert.runModal()
    }

    private func openMainWindow(route: MainWindowRoute) {
        panelController.hidePanel(restoreFocus: false)
        mainWindowController.show(route: route)
    }

    private func markFirstLaunchCompleted() {
        firstLaunchCompleted = true
        mainWindowController.setFirstLaunchCompleted(true)
        panelController.updateShowTutorialButton(
            FirstLaunchHandler.shouldShowTutorialButton(
                firstLaunchCompleted: true,
                showTutorialConfig: settingsStore.snapshot.showTutorial
            )
        )
    }

    private func openTutorialAndDismiss() {
        TutorialButton.openTutorialAndDismiss(
            localeStore: localeStore,
            settingsStore: settingsStore
        )
    }

    @objc private func openMainWindowDevices() {
        openMainWindow(route: .devices)
    }

    @objc private func openMainWindowPairingCode() {
        openMainWindow(route: .pairingCode)
    }

    @objc private func openMainWindowSettings() {
        openMainWindow(route: .settings)
    }

    @objc private func openMainWindowExtension() {
        openMainWindow(route: .extension)
    }

    @objc private func openMainWindowImport() {
        openMainWindow(route: .importData)
    }

    @objc private func openMainWindowExport() {
        openMainWindow(route: .exportData)
    }

    @objc private func openMainWindowShortcutKeys() {
        openMainWindow(route: .shortcutKeys)
    }

    private func handleDroppedPastePayload(_ payload: DroppedPastePayload) {
        guard let host = lifecycle.activeHost else { return }
        dropIngestQueue.async { [weak self] in
            do {
                _ = try host.consumeDroppedContent(payload: payload)
            } catch {
                Task { @MainActor [weak self] in
                    guard let self else { return }
                    self.notificationStore.pushLocal(
                        title: error.localizedDescription,
                        messageType: .error
                    )
                }
            }
        }
    }

    @objc private func openMainWindowAbout() {
        openMainWindow(route: .about)
    }

    @objc private func openCheckForUpdates() {
        updateStore.checkForUpdates(
            settings: settingsStore.snapshot,
            localeStore: localeStore,
            notificationStore: notificationStore,
            userInitiated: true
        )
    }

    @objc private func openFaq() {
        if let url = CrossPasteWebURLBuilder.faqURL(localeCode: localeStore.snapshot.locale) {
            NSWorkspace.shared.open(url)
        }
    }

    @objc private func quitApplication() {
        guard !storageStore.isMigrating else { return }
        NSApp.terminate(nil)
    }

    private func relaunchApplicationAfterMigration() {
        let bundleURL = Bundle.main.bundleURL
        if bundleURL.pathExtension.caseInsensitiveCompare("app") == .orderedSame {
            let process = Process()
            process.executableURL = URL(fileURLWithPath: "/usr/bin/open")
            process.arguments = ["-n", bundleURL.path]
            try? process.run()
        } else if let executableURL = Bundle.main.executableURL {
            let process = Process()
            process.executableURL = executableURL
            try? process.run()
        }
        NSApp.terminate(nil)
    }
}
