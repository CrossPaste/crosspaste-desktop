import AppKit
import CrossPasteFFI
import Foundation
import SwiftUI

/// Exact geometry and Dock policy constants matching Kotlin `DesktopAppSize.kt` and `MacAppWindowManager.kt`.
public enum MainWindowMetrics {
    public static let defaultWidth: CGFloat = 600
    public static let defaultHeight: CGFloat = 700
    public static let sidebarWidth: CGFloat = 160
    public static let dividerWidth: CGFloat = 1
    public static let contentWidth: CGFloat = defaultWidth - sidebarWidth - dividerWidth
    public static let windowDecorationHeight: CGFloat = 64
    public static let clampMargin: CGFloat = 32
    public static let minUsableHeightForClamp: CGFloat = 200

    /// Clamps window height to `min(700, usableHeight - 32)` when `usableHeight >= 200`.
    /// Width stays fixed at `600` (the two-column layout does not reflow).
    public static func clampedSize(forUsableScreenHeight usableHeight: CGFloat) -> NSSize {
        let size = CrossPasteFFI.mainWindowClampedLogicalSize(usableHeight: Double(usableHeight))
        return NSSize(width: size.width, height: size.height)
    }

    /// Computes a centered frame on `usableFrame` with the clamped `600 × H` dimensions.
    public static func centeredFrame(in usableFrame: NSRect) -> NSRect {
        let rect = CrossPasteFFI.mainWindowCenteredRect(
            usable: UiLayoutRect(
                x: Double(usableFrame.minX),
                y: Double(usableFrame.minY),
                width: Double(usableFrame.width),
                height: Double(usableFrame.height)
            )
        )
        return NSRect(x: rect.x, y: rect.y, width: rect.width, height: rect.height)
    }

    /// Re-clamps height on re-show while preserving the user's last dragged top-left origin.
    public static func reclampedFrame(preservingTopLeftOf previousFrame: NSRect, in usableFrame: NSRect) -> NSRect {
        let rect = CrossPasteFFI.mainWindowReclampedRect(
            previous: UiLayoutRect(
                x: Double(previousFrame.minX),
                y: Double(previousFrame.minY),
                width: Double(previousFrame.width),
                height: Double(previousFrame.height)
            ),
            usable: UiLayoutRect(
                x: Double(usableFrame.minX),
                y: Double(usableFrame.minY),
                width: Double(usableFrame.width),
                height: Double(usableFrame.height)
            ),
            yAxisUp: true
        )
        return NSRect(x: rect.x, y: rect.y, width: rect.width, height: rect.height)
    }

    /// Picks the display whose frame has the largest overlap area with `previousFrame`, falling
    /// back to `fallbackVisibleFrame` when `previousFrame` is absent or no longer intersects any
    /// connected display.
    public static func targetUsableFrame(
        forPreviousFrame previousFrame: NSRect?,
        displays: [(frame: NSRect, visibleFrame: NSRect)],
        fallbackVisibleFrame: NSRect
    ) -> NSRect {
        guard let previousFrame else {
            return fallbackVisibleFrame
        }
        var bestVisibleFrame: NSRect?
        var bestArea: CGFloat = 0
        for display in displays {
            let overlap = previousFrame.intersection(display.frame)
            guard !overlap.isNull, overlap.width > 0, overlap.height > 0 else { continue }
            let area = overlap.width * overlap.height
            if area > bestArea {
                bestArea = area
                bestVisibleFrame = display.visibleFrame
            }
        }
        return bestVisibleFrame ?? fallbackVisibleFrame
    }

    /// Matches Kotlin `MacAppWindowManager`: Dock icon is visible iff the main window is open and
    /// `config.showDockIcon` is enabled.
    public static func shouldShowDockIcon(mainWindowVisible: Bool, showDockIconConfig: Bool) -> Bool {
        mainWindowVisible && showDockIconConfig
    }
}

/// Routes rendered in the `440 pt` Main Window content pane, mirroring `DesktopRoute.kt`.
public enum MainWindowRoute: Equatable, Hashable, Sendable {
    // Primary sidebar group
    case devices
    case pairingCode
    case settings
    case `extension`

    // Secondary sidebar group
    case importData
    case exportData
    case shortcutKeys
    case share
    case about
    case changeLog

    // Devices sub-pages
    case localDeviceDetail
    case deviceDetail(String)
    case nearbyDeviceDetail(String)

    // Settings sub-pages
    case appearanceSettings
    case pasteboardSettings
    case sourceControl
    case networkSettings
    case storageSettings

    // Extension sub-pages
    case ocrSettings
    case cliTool
    case mcpSettings
    case plugins

    // Header overlay routes
    case notificationCenter
    case account

    /// Localization key for the route title shown in the `64 pt` top decoration bar.
    public var titleKey: String {
        switch self {
        case .devices: return "devices"
        case .pairingCode: return "pairing_code"
        case .settings: return "settings"
        case .extension: return "extension"
        case .importData: return "import"
        case .exportData: return "export"
        case .shortcutKeys: return "shortcut_keys"
        case .share: return "share"
        case .about: return "about"
        case .changeLog: return "change_log"
        case .localDeviceDetail: return "current_device"
        case .deviceDetail: return "device_detail"
        case .nearbyDeviceDetail: return "nearby_device_detail"
        case .appearanceSettings: return "appearance_settings"
        case .pasteboardSettings: return "pasteboard_settings"
        case .sourceControl: return "source_control_settings"
        case .networkSettings: return "network_settings"
        case .storageSettings: return "storage_settings"
        case .ocrSettings: return "ocr_settings"
        case .cliTool: return "command_line"
        case .mcpSettings: return "mcp_settings"
        case .plugins: return "plugins"
        case .notificationCenter: return "notification_center"
        case .account: return "account"
        }
    }

    /// Root sidebar destination highlighted for this route (matching Kotlin `getRootRouteName`).
    public var sidebarRoot: MainWindowRoute {
        switch self {
        case .localDeviceDetail, .deviceDetail, .nearbyDeviceDetail:
            return .devices
        case .appearanceSettings, .pasteboardSettings, .sourceControl, .networkSettings, .storageSettings:
            return .settings
        case .ocrSettings, .cliTool, .mcpSettings, .plugins:
            return .extension
        default:
            return self
        }
    }
}

/// Navigation stack state for the Main Window content pane.
@MainActor
public final class MainWindowRouter: ObservableObject {
    @Published public private(set) var stack: [MainWindowRoute]

    public init(initialRoute: MainWindowRoute = .settings) {
        self.stack = [initialRoute]
    }

    public var currentRoute: MainWindowRoute {
        stack.last ?? .settings
    }

    public var canNavigateBack: Bool {
        stack.count > 1
    }

    public var sidebarRoot: MainWindowRoute {
        if (currentRoute == .notificationCenter || currentRoute == .account), stack.count >= 2 {
            return stack[stack.count - 2].sidebarRoot
        }
        return currentRoute.sidebarRoot
    }

    public func navigate(to route: MainWindowRoute) {
        if currentRoute == route { return }
        stack.append(route)
    }

    public func navigateAndClearStack(to route: MainWindowRoute) {
        stack = [route]
    }

    public func navigateBack() {
        guard stack.count > 1 else { return }
        stack.removeLast()
    }
}

/// Origin of a Main Window presentation, mirroring Kotlin `WindowTrigger`.
public enum MainWindowTrigger: Equatable, Sendable {
    /// Explicitly opened by a local user gesture (tray, menu, settings button).
    case user
    /// Brought forward by a remote/system event (e.g. incoming `/sync/showPairingCode`).
    case system
}

/// Manages the centered `600 × 700` Main Window (`CrossPaste`), its macOS Dock icon policy,
/// always-on-top state, and live search-window height preview callbacks.
@MainActor
public final class MainWindowController: NSObject, NSWindowDelegate {
    private let localeStore: LocaleStore
    private let settingsStore: SettingsStore
    private let shortcutsStore: ShortcutsStore
    private let devicesStore: DevicesStore
    private let accountStore: AccountStore
    private let storageStore: StorageStore
    private let notificationStore: NotificationStore
    private let updateStore: UpdateCheckStore
    private let pluginsStore: PluginsStore
    private let lifecycle: AppLifecycleController?
    public let router: MainWindowRouter
    public let shareActionCoordinator: ShareActionCoordinator

    public nonisolated static let defaultIdleTeardownDelaySeconds: TimeInterval = 15

    private var window: NSWindow?
    private var hostingView: NSHostingView<MainWindowView>?
    private var idleTeardownTask: Task<Void, Never>?
    private let idleTeardownDelaySeconds: TimeInterval
    private var hasShownOnce = false
    private var lastFrame: NSRect?
    private var alwaysOnTop = false
    private var isWindowVisible = false
    private var isWindowMiniaturized = false
    private var allowLocalPairingAcceptance = false
    private var firstLaunchCompleted = false

    public var onPreviewSearchWindowHeight: ((CGFloat) -> Void)?
    public var onEndSearchWindowHeightPreview: (() -> Void)?
    public var onDropPastePayload: ((DroppedPastePayload) -> Void)?
    public var onOpenTutorial: (() -> Void)?
    public var onQuitApplication: (() -> Void)?

    public init(
        localeStore: LocaleStore,
        settingsStore: SettingsStore,
        shortcutsStore: ShortcutsStore? = nil,
        devicesStore: DevicesStore? = nil,
        accountStore: AccountStore? = nil,
        storageStore: StorageStore? = nil,
        notificationStore: NotificationStore? = nil,
        updateStore: UpdateCheckStore? = nil,
        pluginsStore: PluginsStore? = nil,
        lifecycle: AppLifecycleController? = nil,
        router: MainWindowRouter? = nil,
        shareActionCoordinator: ShareActionCoordinator? = nil,
        idleTeardownDelaySeconds: TimeInterval = MainWindowController.defaultIdleTeardownDelaySeconds
    ) {
        self.localeStore = localeStore
        self.settingsStore = settingsStore
        self.shortcutsStore = shortcutsStore ?? ShortcutsStore()
        self.devicesStore = devicesStore ?? DevicesStore()
        self.accountStore = accountStore ?? AccountStore(localeStore: localeStore)
        self.storageStore = storageStore ?? StorageStore()
        self.notificationStore = notificationStore ?? NotificationStore()
        self.updateStore = updateStore ?? UpdateCheckStore()
        self.pluginsStore = pluginsStore ?? PluginsStore()
        self.lifecycle = lifecycle
        self.router = router ?? MainWindowRouter(initialRoute: .devices)
        self.shareActionCoordinator = shareActionCoordinator ?? ShareActionCoordinator()
        self.idleTeardownDelaySeconds = max(idleTeardownDelaySeconds, 0)
        super.init()
    }

    deinit {
        idleTeardownTask?.cancel()
    }

    /// True while the underlying AppKit `NSWindow` and SwiftUI `NSHostingView` are resident.
    public var hasResidentWindow: Bool {
        window != nil || hostingView != nil
    }

    public var isVisible: Bool {
        window?.isVisible ?? false
    }

    public var isKeyWindow: Bool {
        window?.isKeyWindow ?? false
    }

    public var hasAttachedSheet: Bool {
        window?.attachedSheet != nil
    }

    public func show(route: MainWindowRoute? = nil, trigger: MainWindowTrigger = .user) {
        cancelIdleTeardown()
        if let route {
            router.navigateAndClearStack(to: route)
        }

        isWindowVisible = true
        isWindowMiniaturized = false
        switch trigger {
        case .user:
            allowLocalPairingAcceptance = true
        case .system:
            // Preserve existing local authorization (initial `false`, cleared only by explicit
            // `hide()` / `windowWillClose(_:)`). Restoring a minimized Pairing Code window on a
            // remote wake must not revoke local authorization and close the shared acceptance window.
            break
        }
        let usableFrame = resolveUsableFrame(forExistingWindow: window)

        let targetFrame: NSRect
        if hasShownOnce, let previous = lastFrame {
            targetFrame = MainWindowMetrics.reclampedFrame(preservingTopLeftOf: previous, in: usableFrame)
        } else {
            targetFrame = MainWindowMetrics.centeredFrame(in: usableFrame)
            hasShownOnce = true
        }
        let win = ensureWindow(initialFrame: targetFrame)
        win.setFrame(targetFrame, display: true)
        lastFrame = targetFrame

        applyDockPolicy(mainWindowVisible: true)
        win.level = alwaysOnTop ? .floating : .normal
        NSApp.activate(ignoringOtherApps: true)
        win.makeKeyAndOrderFront(nil)
        devicesStore.setLocalPairingAcceptanceActive(
            isWindowVisible && allowLocalPairingAcceptance && router.currentRoute == .pairingCode
        )
        devicesStore.setPairingQrActive(
            isWindowVisible && !isWindowMiniaturized && router.currentRoute == .pairingCode
        )
        accountStore.checkSessionIfDue()
    }

    public func hide() {
        guard let window, window.isVisible || window.isMiniaturized else { return }
        lastFrame = window.frame
        onEndSearchWindowHeightPreview?()
        isWindowVisible = false
        isWindowMiniaturized = false
        allowLocalPairingAcceptance = false
        shortcutsStore.endEditing()
        shortcutsStore.showGrantAccessibilityDialog = false
        shareActionCoordinator.cancelPending()
        devicesStore.setLocalPairingAcceptanceActive(false)
        devicesStore.setPairingQrActive(false)
        window.orderOut(nil)
        rebuildRootView()
        applyDockPolicy(mainWindowVisible: false)
        scheduleIdleTeardown()
    }

    public func toggle(route: MainWindowRoute? = nil) {
        if isVisible {
            if let route, router.currentRoute != route {
                router.navigateAndClearStack(to: route)
                window?.makeKeyAndOrderFront(nil)
                NSApp.activate(ignoringOtherApps: true)
            } else {
                hide()
            }
        } else {
            show(route: route)
        }
    }

    public func toggleAlwaysOnTop() {
        alwaysOnTop.toggle()
        window?.level = alwaysOnTop ? .floating : .normal
        rebuildRootView()
    }

    /// Re-evaluates the macOS Dock icon policy whenever `settings.showDockIcon` changes.
    public func refreshDockPolicy() {
        applyDockPolicy(mainWindowVisible: isVisible)
    }

    public func setFirstLaunchCompleted(_ completed: Bool) {
        guard firstLaunchCompleted != completed else { return }
        firstLaunchCompleted = completed
        rebuildRootView()
    }

    // MARK: - NSWindowDelegate

    public func windowShouldClose(_ sender: NSWindow) -> Bool {
        hide()
        return false
    }

    public func windowWillClose(_ notification: Notification) {
        isWindowVisible = false
        isWindowMiniaturized = false
        allowLocalPairingAcceptance = false
        shortcutsStore.endEditing()
        shortcutsStore.showGrantAccessibilityDialog = false
        shareActionCoordinator.cancelPending()
        devicesStore.setLocalPairingAcceptanceActive(false)
        devicesStore.setPairingQrActive(false)
        rebuildRootView()
        applyDockPolicy(mainWindowVisible: false)
        scheduleIdleTeardown()
    }

    public func windowDidMiniaturize(_ notification: Notification) {
        isWindowMiniaturized = true
        devicesStore.setPairingQrActive(false)
        rebuildRootView()
    }

    public func windowDidDeminiaturize(_ notification: Notification) {
        cancelIdleTeardown()
        isWindowMiniaturized = false
        devicesStore.setPairingQrActive(isWindowVisible && router.currentRoute == .pairingCode)
        rebuildRootView()
    }

    /// Immediately releases the hidden main window, its SwiftUI hosting tree, and CoreAnimation
    /// backing store when hidden and not miniaturized. Reopening rebuilds at `lastFrame`.
    public func teardownIdleWindowIfHidden() {
        idleTeardownTask?.cancel()
        idleTeardownTask = nil
        guard !isWindowVisible, !isWindowMiniaturized else { return }
        guard
            devicesStore.activeDialog == nil,
            !accountStore.isSignInModalVisible,
            !accountStore.snapshot.removedFromAccount
        else { return }
        guard let window, !window.isVisible, !window.isMiniaturized, window.attachedSheet == nil else {
            return
        }
        hostingView?.removeFromSuperview()
        hostingView = nil
        window.delegate = nil
        window.contentView = nil
        window.orderOut(nil)
        window.close()
        self.window = nil
        lifecycle?.activeHost?.releaseIdleMemory()
        MemoryPressureReleaser.relieveIdleMemory()
    }

    private func scheduleIdleTeardown() {
        idleTeardownTask?.cancel()
        let delay = idleTeardownDelaySeconds
        idleTeardownTask = Task { @MainActor [weak self] in
            if delay > 0 {
                let ns = UInt64((delay * 1_000_000_000.0).rounded())
                try? await Task.sleep(nanoseconds: ns)
            }
            guard !Task.isCancelled else { return }
            self?.teardownIdleWindowIfHidden()
        }
    }

    private func cancelIdleTeardown() {
        idleTeardownTask?.cancel()
        idleTeardownTask = nil
    }

    public func windowDidMove(_ notification: Notification) {
        if let window {
            lastFrame = window.frame
        }
    }

    // MARK: - Private

    private func resolveUsableFrame(forExistingWindow existingWindow: NSWindow? = nil) -> NSRect {
        let fallback = (existingWindow?.screen ?? NSScreen.main ?? NSScreen.screens.first)?.visibleFrame
            ?? NSRect(x: 0, y: 0, width: 1440, height: 900)
        let displays = NSScreen.screens.map { (frame: $0.frame, visibleFrame: $0.visibleFrame) }
        return MainWindowMetrics.targetUsableFrame(
            forPreviousFrame: hasShownOnce ? lastFrame : nil,
            displays: displays,
            fallbackVisibleFrame: fallback
        )
    }

    private func ensureWindow(initialFrame: NSRect) -> NSWindow {
        if let window {
            rebuildRootView()
            return window
        }

        let styleMask: NSWindow.StyleMask = [.titled, .closable, .miniaturizable, .fullSizeContentView]
        let win = NSWindow(
            contentRect: initialFrame,
            styleMask: styleMask,
            backing: .buffered,
            defer: false
        )
        win.title = "CrossPaste"
        win.titleVisibility = .hidden
        win.titlebarAppearsTransparent = true
        win.isMovableByWindowBackground = true
        win.isReleasedWhenClosed = false
        win.delegate = self

        let hosting = NSHostingView(rootView: makeRootView())
        hosting.sizingOptions = []
        hosting.autoresizingMask = [.width, .height]
        hosting.frame = NSRect(origin: .zero, size: initialFrame.size)
        win.contentView = hosting

        self.window = win
        self.hostingView = hosting
        return win
    }

    private func rebuildRootView() {
        hostingView?.rootView = makeRootView()
    }

    private func makeRootView() -> MainWindowView {
        MainWindowView(
            localeStore: localeStore,
            settingsStore: settingsStore,
            shortcutsStore: shortcutsStore,
            devicesStore: devicesStore,
            accountStore: accountStore,
            storageStore: storageStore,
            notificationStore: notificationStore,
            updateStore: updateStore,
            pluginsStore: pluginsStore,
            router: router,
            shareActionCoordinator: shareActionCoordinator,
            alwaysOnTop: alwaysOnTop,
            isWindowVisible: isWindowVisible,
            isWindowMiniaturized: isWindowMiniaturized,
            allowLocalPairingAcceptance: allowLocalPairingAcceptance,
            firstLaunchCompleted: firstLaunchCompleted,
            onOpenTutorial: { [weak self] in
                self?.onOpenTutorial?()
            },
            onUserNavigation: { [weak self] in
                guard let self, self.isWindowVisible, !self.allowLocalPairingAcceptance else { return }
                self.allowLocalPairingAcceptance = true
                self.rebuildRootView()
            },
            onToggleAlwaysOnTop: { [weak self] in
                self?.toggleAlwaysOnTop()
            },
            onPreviewSearchWindowHeight: { [weak self] height in
                self?.onPreviewSearchWindowHeight?(height)
            },
            onEndSearchWindowHeightPreview: { [weak self] in
                self?.onEndSearchWindowHeightPreview?()
            },
            onDropPastePayload: { [weak self] payload in
                self?.onDropPastePayload?(payload)
            },
            onQuit: { [weak self] in
                self?.onQuitApplication?()
            }
        )
    }

    private func applyDockPolicy(mainWindowVisible: Bool) {
        guard let app = NSApp else { return }
        let showDock = MainWindowMetrics.shouldShowDockIcon(
            mainWindowVisible: mainWindowVisible,
            showDockIconConfig: settingsStore.snapshot.showDockIcon
        )
        let desiredPolicy: NSApplication.ActivationPolicy = showDock ? .regular : .accessory
        if app.activationPolicy() != desiredPolicy {
            if desiredPolicy == .regular {
                AppIconLoader.applyApplicationIcon(to: app)
            }
            app.setActivationPolicy(desiredPolicy)
            if desiredPolicy == .regular {
                app.activate(ignoringOtherApps: true)
            }
        }
    }
}
