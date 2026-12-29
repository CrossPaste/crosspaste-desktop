import AppKit
import CrossPasteFFI
import SwiftUI
import UniformTypeIdentifiers

/// 1:1 macOS implementation of Kotlin `CrossPasteMainWindowContent.kt`, `MainMenuView.kt`, and
/// `WindowDecoration.kt`: `160 pt` sidebar + `1 pt` vertical divider + `440 pt` content column.
public struct MainWindowView: View {
    @ObservedObject public var localeStore: LocaleStore
    @ObservedObject public var settingsStore: SettingsStore
    @ObservedObject public var shortcutsStore: ShortcutsStore
    @ObservedObject public var devicesStore: DevicesStore
    @ObservedObject public var accountStore: AccountStore
    @ObservedObject public var storageStore: StorageStore
    @ObservedObject public var notificationStore: NotificationStore
    @ObservedObject public var updateStore: UpdateCheckStore
    @ObservedObject public var pluginsStore: PluginsStore
    @ObservedObject public var router: MainWindowRouter
    @ObservedObject private var systemAppearance: SystemAppearanceObserver
    public let shareActionCoordinator: ShareActionCoordinator

    @State private var isBackHeaderHovered = false
    @State private var isDropTargeted = false

    public let alwaysOnTop: Bool
    public let isWindowVisible: Bool
    public let isWindowMiniaturized: Bool
    public let allowLocalPairingAcceptance: Bool
    public let firstLaunchCompleted: Bool
    public let onOpenTutorial: () -> Void
    public let onUserNavigation: () -> Void
    public let onToggleAlwaysOnTop: () -> Void
    public let onPreviewSearchWindowHeight: (CGFloat) -> Void
    public let onEndSearchWindowHeightPreview: () -> Void
    public let onDropPastePayload: (DroppedPastePayload) -> Void
    public let onQuit: () -> Void

    private var theme: CrossPasteTheme {
        CrossPasteTheme.resolve(
            themeMode: settingsStore.snapshot.themeMode,
            isSystemDark: systemAppearance.isSystemDark,
            fontURI: settingsStore.snapshot.font
        )
    }

    @MainActor
    public init(
        localeStore: LocaleStore,
        settingsStore: SettingsStore,
        shortcutsStore: ShortcutsStore? = nil,
        devicesStore: DevicesStore,
        accountStore: AccountStore? = nil,
        storageStore: StorageStore? = nil,
        notificationStore: NotificationStore,
        updateStore: UpdateCheckStore? = nil,
        pluginsStore: PluginsStore? = nil,
        router: MainWindowRouter,
        shareActionCoordinator: ShareActionCoordinator? = nil,
        systemAppearance: SystemAppearanceObserver? = nil,
        alwaysOnTop: Bool,
        isWindowVisible: Bool = true,
        isWindowMiniaturized: Bool = false,
        allowLocalPairingAcceptance: Bool = true,
        firstLaunchCompleted: Bool = false,
        onOpenTutorial: @escaping () -> Void = {},
        onUserNavigation: @escaping () -> Void = {},
        onToggleAlwaysOnTop: @escaping () -> Void,
        onPreviewSearchWindowHeight: @escaping (CGFloat) -> Void,
        onEndSearchWindowHeightPreview: @escaping () -> Void,
        onDropPastePayload: @escaping (DroppedPastePayload) -> Void = { _ in },
        onQuit: @escaping () -> Void
    ) {
        self.localeStore = localeStore
        self.settingsStore = settingsStore
        self.shortcutsStore = shortcutsStore ?? ShortcutsStore()
        self.devicesStore = devicesStore
        self.accountStore = accountStore ?? AccountStore(localeStore: localeStore)
        self.storageStore = storageStore ?? StorageStore()
        self.notificationStore = notificationStore
        self.updateStore = updateStore ?? UpdateCheckStore()
        self.pluginsStore = pluginsStore ?? PluginsStore()
        self.router = router
        self.shareActionCoordinator = shareActionCoordinator ?? ShareActionCoordinator()
        self._systemAppearance = ObservedObject(wrappedValue: systemAppearance ?? .shared)
        self.alwaysOnTop = alwaysOnTop
        self.isWindowVisible = isWindowVisible
        self.isWindowMiniaturized = isWindowMiniaturized
        self.allowLocalPairingAcceptance = allowLocalPairingAcceptance
        self.firstLaunchCompleted = firstLaunchCompleted
        self.onOpenTutorial = onOpenTutorial
        self.onUserNavigation = onUserNavigation
        self.onToggleAlwaysOnTop = onToggleAlwaysOnTop
        self.onPreviewSearchWindowHeight = onPreviewSearchWindowHeight
        self.onEndSearchWindowHeightPreview = onEndSearchWindowHeightPreview
        self.onDropPastePayload = onDropPastePayload
        self.onQuit = onQuit
    }

    public var body: some View {
        let activeTheme = theme
        ZStack {
            HStack(spacing: 0) {
                sidebarColumn
                    .frame(width: MainWindowMetrics.sidebarWidth)
                    .frame(maxHeight: .infinity)
                    .background(activeTheme.sidebarBackground)

                Rectangle()
                    .fill(activeTheme.outlineVariant)
                    .frame(width: MainWindowMetrics.dividerWidth)
                    .frame(maxHeight: .infinity)

                contentColumn
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                    .background(activeTheme.contentBackground)
            }

            CrossMouseTopNoticeOverlay(
                localeStore: localeStore,
                settingsStore: settingsStore,
                shortcutsStore: shortcutsStore,
                devicesStore: devicesStore,
                accountStore: accountStore,
                storageStore: storageStore,
                updateStore: updateStore,
                notificationStore: notificationStore,
                pluginsStore: pluginsStore,
                router: router,
                isWindowVisible: isWindowVisible && !isWindowMiniaturized
            )

            DevicesModalOverlay(
                localeStore: localeStore,
                devicesStore: devicesStore
            )

            AccountModalOverlay(
                localeStore: localeStore,
                accountStore: accountStore
            )

            ShortcutsModalOverlay(
                localeStore: localeStore,
                shortcutsStore: shortcutsStore,
                notificationStore: notificationStore,
                isShowingStartupGrantPrompt: settingsStore.isShowingGrantAccessibilityPrompt(
                    hasBlockingModal: devicesStore.activeDialog != nil
                        || devicesStore.snapshot.unverifiedDevice != nil
                        || accountStore.isSignInModalVisible
                        || accountStore.snapshot.removedFromAccount
                        || storageStore.isMigrating
                        || updateStore.showUpdateDialog
                ),
                onDismissStartupGrantPrompt: {
                    settingsStore.dismissGrantAccessibilityPrompt()
                },
                onAccessibilityGrantedConfirm: {
                    settingsStore.dismissGrantAccessibilityPrompt()
                }
            )

            StorageModalOverlay(
                localeStore: localeStore,
                storageStore: storageStore,
                notificationStore: notificationStore
            )

            UpdateAvailableModalOverlay(
                localeStore: localeStore,
                updateStore: updateStore
            )

            InstallCliModalOverlay(
                localeStore: localeStore,
                settingsStore: settingsStore,
                shortcutsStore: shortcutsStore,
                devicesStore: devicesStore,
                accountStore: accountStore,
                storageStore: storageStore,
                updateStore: updateStore,
                notificationStore: notificationStore
            )

            NotificationToastOverlay(notificationStore: notificationStore)

            TokenPopupOverlay(
                localeStore: localeStore,
                devicesStore: devicesStore
            )

            if isDropTargeted {
                DragTargetOverlayView(
                    localeStore: localeStore,
                    onImportPage: router.currentRoute == .importData
                )
                .transition(.opacity.combined(with: .scale(scale: 0.94)))
            }
        }
        .animation(.easeInOut(duration: 0.22), value: isDropTargeted)
        .ignoresSafeArea(.container, edges: .top)
        .environment(\.crossPasteTheme, activeTheme)
        .environment(\.crossPasteFontFamily, activeTheme.fontFamily)
        .environment(\.layoutDirection, localeStore.swiftUILayoutDirection)
        .environment(\.colorScheme, activeTheme.colorScheme)
        .preferredColorScheme(activeTheme.colorScheme)
        .onDrop(
            of: Self.supportedDropTypes,
            isTargeted: $isDropTargeted
        ) { providers in
            handleDroppedProviders(providers)
        }
        .onAppear {
            if isWindowVisible {
                settingsStore.probeAccessibilityPermissionIfNeeded()
                settingsStore.probeCliToolStatusIfNeeded()
            }
        }
        .onChange(of: settingsStore.isAttached) { _, attached in
            if attached && isWindowVisible {
                settingsStore.probeAccessibilityPermissionIfNeeded()
                settingsStore.probeCliToolStatusIfNeeded()
            }
        }
        .onChange(of: isWindowVisible) { _, visible in
            if visible {
                settingsStore.probeAccessibilityPermissionIfNeeded()
                settingsStore.probeCliToolStatusIfNeeded()
            }
        }
        .onChange(of: router.currentRoute) { oldRoute, nextRoute in
            if isWindowVisible && !allowLocalPairingAcceptance && oldRoute != nextRoute {
                onUserNavigation()
            }
        }
    }

    // MARK: - Sidebar (`MainMenuView.kt`, 160 pt)

    private var sidebarColumn: some View {
        GeometryReader { proxy in
            MainWindowScrollView {
                VStack(spacing: 0) {
                    // Reserve top space for macOS traffic lights (64 pt windowDecorationHeight).
                    Color.clear
                        .frame(height: MainWindowMetrics.windowDecorationHeight)

                    // Top primary group (height 36, icon 18, font 14)
                    VStack(spacing: 2) {
                        sidebarButton(route: .devices, icon: .devices, compact: false)
                        sidebarButton(route: .pairingCode, icon: .vpnKey, compact: false)
                        sidebarButton(route: .settings, icon: .settings, compact: false)
                        sidebarButton(
                            route: .extension,
                            icon: .extension,
                            compact: false,
                            showBadge: pluginsStore.crossMousePromo.showExtensionsBadge
                        )
                    }
                    .padding(.horizontal, 8)

                    Spacer(minLength: 16)

                    // Bottom secondary group (height 34, icon 16, font 13)
                    VStack(spacing: 2) {
                        Rectangle()
                            .fill(theme.outlineVariant)
                            .frame(height: 1)
                            .padding(.horizontal, 4)
                            .padding(.bottom, 4)

                        if FirstLaunchHandler.shouldShowTutorialButton(
                            firstLaunchCompleted: firstLaunchCompleted,
                            showTutorialConfig: settingsStore.snapshot.showTutorial
                        ) {
                            HStack {
                                TutorialButton(localeStore: localeStore, action: onOpenTutorial)
                                Spacer(minLength: 0)
                            }
                            .padding(.horizontal, 8)
                            .padding(.vertical, 4)
                        }

                        sidebarButton(route: .importData, icon: .download, compact: true)
                        sidebarButton(route: .exportData, icon: .upload, compact: true)
                        sidebarButton(route: .shortcutKeys, icon: .keyboard, compact: true)
                        sidebarButton(route: .share, icon: .share, compact: true)
                        sidebarButton(route: .about, icon: .info, compact: true)
                        sidebarButton(
                            route: .changeLog,
                            icon: .autoAwesome,
                            compact: true,
                            showBadge: settingsStore.snapshot.showChangelogBadge
                        )

                        SidebarActionRow(
                            title: localeStore.t("check_for_updates"),
                            icon: .refresh,
                            selected: false,
                            compact: true,
                            tintColor: nil
                        ) {
                            updateStore.checkForUpdates(
                                settings: settingsStore.snapshot,
                                localeStore: localeStore,
                                notificationStore: notificationStore,
                                userInitiated: true
                            )
                        }

                        SidebarActionRow(
                            title: localeStore.t("quit"),
                            icon: .exitToApp,
                            selected: false,
                            compact: true,
                            tintColor: theme.error,
                            isDisabled: storageStore.isMigrating
                        ) {
                            guard !storageStore.isMigrating else { return }
                            onQuit()
                        }
                    }
                    .padding(.horizontal, 8)
                    .padding(.bottom, 16)
                }
                .frame(minHeight: proxy.size.height)
            }
        }
    }

    private func sidebarButton(
        route: MainWindowRoute,
        icon: CrossPasteIcon,
        compact: Bool,
        showBadge: Bool = false
    ) -> some View {
        SidebarActionRow(
            title: localeStore.t(route.titleKey),
            icon: icon,
            selected: router.sidebarRoot == route,
            compact: compact,
            tintColor: nil,
            showBadge: showBadge
        ) {
            onUserNavigation()
            router.navigateAndClearStack(to: route)
        }
    }

    // MARK: - Content Column (`WindowDecoration.kt` + `DesktopScreenProvider.kt`)

    private var contentColumn: some View {
        VStack(spacing: 0) {
            topDecorationBar

            if let errorMessage = settingsStore.lastErrorMessage {
                HStack(spacing: 8) {
                    CrossPasteIconView(.warningFilled, size: 15)
                        .foregroundStyle(theme.onErrorContainer)
                    Text(errorMessage)
                        .font(theme.font(size: 12))
                        .foregroundStyle(theme.onErrorContainer)
                        .lineLimit(2)
                    Spacer()
                    Button {
                        settingsStore.lastErrorMessage = nil
                    } label: {
                        CrossPasteIconView(.close, size: 14)
                            .foregroundStyle(theme.onErrorContainer)
                    }
                    .buttonStyle(.plain)
                }
                .padding(.horizontal, 12)
                .padding(.vertical, 8)
                .background(theme.errorContainer)
                .clipShape(RoundedRectangle(cornerRadius: 8, style: .continuous))
                .padding(.horizontal, 16)
                .padding(.bottom, 8)
            }

            routeContent
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .disabled(!settingsStore.isAttached && !settingsStore.allowOfflineMutations)
        }
    }

    private var topDecorationBar: some View {
        HStack(spacing: 8) {
            if router.canNavigateBack {
                Button {
                    router.navigateBack()
                } label: {
                    topHeaderTitleContent(showBackIcon: true)
                        .padding(.leading, isBackHeaderHovered ? 8 : 0)
                        .padding(.trailing, 16)
                        .frame(height: 48)
                        .background(
                            RoundedRectangle(cornerRadius: 8, style: .continuous)
                                .fill(isBackHeaderHovered ? theme.onSurface.opacity(0.16) : Color.clear)
                        )
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .onHover { hovered in
                    withAnimation(.easeInOut(duration: 0.15)) {
                        isBackHeaderHovered = hovered
                    }
                }
            } else {
                topHeaderTitleContent(showBackIcon: false)
                    .padding(.trailing, 16)
                    .frame(height: 48)
            }

            Spacer()

            // Account sign-in / avatar entry (left of notification bell)
            AccountTopBarButton(
                localeStore: localeStore,
                accountStore: accountStore,
                isAccountRouteOpen: router.currentRoute == .account,
                onOpenSignIn: {
                    onUserNavigation()
                    accountStore.openSignInModal()
                },
                onOpenAccount: {
                    onUserNavigation()
                    router.navigate(to: .account)
                }
            )

            // Notification center bell button (mirrors Kotlin `MainWindow.kt`)
            let notificationCenterOpen = router.currentRoute == .notificationCenter
            Button {
                onUserNavigation()
                router.navigate(to: .notificationCenter)
            } label: {
                ZStack(alignment: .topTrailing) {
                    CrossPasteIconView(.notifications, size: 20)
                        .foregroundStyle(
                            notificationCenterOpen
                                ? theme.onSurfaceVariant.opacity(0.45)
                                : theme.onSurface
                        )
                        .frame(width: 32, height: 32)
                    if notificationStore.hasSavedNotifications && !notificationCenterOpen {
                        Circle()
                            .fill(theme.primary)
                            .frame(width: 7, height: 7)
                            .offset(x: -5, y: 5)
                    }
                }
            }
            .buttonStyle(.plain)
            .disabled(notificationCenterOpen)
            .help(localeStore.t("notification_center"))

            Button(action: onToggleAlwaysOnTop) {
                CrossPasteIconView(alwaysOnTop ? .pushPinFilled : .pushPin, size: 20)
                    .foregroundStyle(alwaysOnTop ? theme.primary : theme.onSurface)
                    .frame(width: 32, height: 32)
                    .background(
                        RoundedRectangle(cornerRadius: 8, style: .continuous)
                            .fill(alwaysOnTop ? theme.primaryContainer : Color.clear)
                    )
            }
            .buttonStyle(.plain)
            .help(localeStore.t("always_on_top"))
        }
        .padding(.horizontal, 16)
        .frame(height: MainWindowMetrics.windowDecorationHeight)
    }

    private func topHeaderTitleContent(showBackIcon: Bool) -> some View {
        HStack(spacing: 4) {
            if showBackIcon {
                CrossPasteIconView(.chevronLeft, size: 24)
                    .foregroundStyle(theme.onSurface)
            }
            Text(localeStore.t(router.currentRoute.titleKey))
                .font(theme.font(size: 24, weight: .regular))
                .foregroundStyle(theme.onSurface)
                .lineLimit(1)
        }
        .padding(.vertical, 6)
    }

    @ViewBuilder
    private var routeContent: some View {
        switch router.currentRoute {
        case .settings:
            SettingsRootView(
                localeStore: localeStore,
                settingsStore: settingsStore,
                router: router
            )
        case .appearanceSettings:
            AppearanceSettingsView(
                localeStore: localeStore,
                settingsStore: settingsStore,
                onPreviewSearchWindowHeight: onPreviewSearchWindowHeight,
                onEndSearchWindowHeightPreview: onEndSearchWindowHeightPreview
            )
        case .pasteboardSettings:
            PasteboardSettingsView(
                localeStore: localeStore,
                settingsStore: settingsStore,
                router: router
            )
        case .sourceControl:
            SourceControlView(
                localeStore: localeStore,
                settingsStore: settingsStore
            )
        case .networkSettings:
            NetworkSettingsView(
                localeStore: localeStore,
                settingsStore: settingsStore,
                devicesStore: devicesStore
            )
        case .storageSettings:
            StorageSettingsView(
                localeStore: localeStore,
                settingsStore: settingsStore,
                storageStore: storageStore,
                notificationStore: notificationStore
            )
        case .shortcutKeys:
            ShortcutKeysView(
                localeStore: localeStore,
                shortcutsStore: shortcutsStore
            )
        case .about:
            AboutSettingsView(
                localeStore: localeStore,
                settingsStore: settingsStore,
                router: router
            )
        case .devices:
            DevicesPageView(
                localeStore: localeStore,
                devicesStore: devicesStore,
                pluginsStore: pluginsStore,
                router: router
            )
        case let .deviceDetail(appInstanceId):
            DeviceDetailPageView(
                localeStore: localeStore,
                devicesStore: devicesStore,
                router: router,
                appInstanceId: appInstanceId
            )
        case let .nearbyDeviceDetail(appInstanceId):
            NearbyDeviceDetailPageView(
                localeStore: localeStore,
                devicesStore: devicesStore,
                router: router,
                appInstanceId: appInstanceId
            )
        case .pairingCode:
            PairingCodePageView(
                localeStore: localeStore,
                settingsStore: settingsStore,
                devicesStore: devicesStore,
                isWindowVisible: isWindowVisible,
                isWindowMiniaturized: isWindowMiniaturized,
                allowLocalPairingAcceptance: allowLocalPairingAcceptance
            )
        case .extension:
            ExtensionHubView(
                localeStore: localeStore,
                settingsStore: settingsStore,
                notificationStore: notificationStore,
                pluginsStore: pluginsStore,
                router: router
            )
        case .ocrSettings:
            OCRSettingsView(
                localeStore: localeStore,
                settingsStore: settingsStore
            )
        case .cliTool:
            CliToolView(
                localeStore: localeStore,
                notificationStore: notificationStore
            )
        case .mcpSettings:
            McpExtensionView(
                localeStore: localeStore,
                settingsStore: settingsStore,
                notificationStore: notificationStore
            )
        case .plugins:
            PluginsExtensionView(
                localeStore: localeStore,
                settingsStore: settingsStore,
                pluginsStore: pluginsStore
            )
        case .notificationCenter:
            NotificationCenterView(
                localeStore: localeStore,
                notificationStore: notificationStore
            )
        case .account:
            AccountView(
                localeStore: localeStore,
                accountStore: accountStore,
                router: router
            )
        case .importData:
            ImportRouteView(
                localeStore: localeStore,
                storageStore: storageStore,
                notificationStore: notificationStore
            )
        case .exportData:
            ExportRouteView(
                localeStore: localeStore,
                settingsStore: settingsStore,
                storageStore: storageStore,
                notificationStore: notificationStore
            )
        case .share:
            ShareRouteView(
                localeStore: localeStore,
                notificationStore: notificationStore,
                actionCoordinator: shareActionCoordinator,
                isWindowVisible: isWindowVisible
            )
        case .changeLog:
            ChangeLogView(
                localeStore: localeStore,
                settingsStore: settingsStore,
                updateStore: updateStore
            )
        }
    }

    private static let supportedDropTypes: [UTType] = [
        .fileURL,
        .image,
        .url,
        .html,
        .rtf,
        .plainText,
        .utf8PlainText,
    ]

    /// Routes dropped providers matching Kotlin `DragTargetContentView.kt`:
    /// - Starts every `NSItemProvider` load synchronously BEFORE returning from `onDrop` so
    ///   SwiftUI/AppKit keeps drag data and security-scoped URL promises alive until read.
    /// - On the Import route, a single regular `.data` file populates the import picker.
    /// - Otherwise forwards the extracted `DroppedPastePayload` to Rust to store and sync.
    private func handleDroppedProviders(_ providers: [NSItemProvider]) -> Bool {
        guard !providers.isEmpty else { return false }
        let onImportPage = router.currentRoute == .importData
        let source = NSWorkspace.shared.frontmostApplication?.localizedName
        let storageStore = self.storageStore
        let onDropPastePayload = self.onDropPastePayload

        return MainWindowDropExtractor.startExtraction(from: providers, source: source) { extracted in
            if onImportPage, let singleArchive = MainWindowDropExtractor.singleImportArchiveURL(from: extracted) {
                Task { @MainActor in
                    storageStore.selectImportFile(singleArchive)
                }
                return
            }
            guard !MainWindowDropExtractor.isEmpty(extracted) else { return }
            Task { @MainActor in
                onDropPastePayload(extracted)
            }
        }
    }
}

/// 1:1 macOS visual port of Kotlin `DragTargetContentView.kt` drop overlay.
private struct DragTargetOverlayView: View {
    @ObservedObject var localeStore: LocaleStore
    let onImportPage: Bool

    @Environment(\.crossPasteTheme) private var theme

    var body: some View {
        ZStack {
            theme.contentBackground.opacity(0.85)
                .ignoresSafeArea()

            VStack(spacing: 0) {
                ZStack {
                    RoundedRectangle(cornerRadius: 32, style: .continuous)
                        .fill(theme.primaryContainer)
                        .frame(width: 64, height: 64)
                    CrossPasteIconView(
                        onImportPage ? .uploadFile : .contentPaste,
                        size: 32
                    )
                    .foregroundStyle(theme.onPrimaryContainer)
                }

                Spacer().frame(height: 16)

                Text(localeStore.t(onImportPage ? "drop_to_import" : "drop_to_clipboard_and_sync"))
                    .font(theme.font(size: 16, weight: .medium))
                    .foregroundStyle(theme.onSurface)
                    .multilineTextAlignment(.center)

                Spacer().frame(height: 8)

                Text(localeStore.t(onImportPage ? "drop_import_hint" : "drop_hint"))
                    .font(theme.font(size: 12, weight: .regular))
                    .foregroundStyle(theme.onSurfaceVariant)
                    .multilineTextAlignment(.center)
            }
            .frame(maxWidth: .infinity)
            .padding(.vertical, 32)
            .padding(.horizontal, 16)
            .background(
                RoundedRectangle(cornerRadius: 24, style: .continuous)
                    .fill(theme.sectionCardBackground)
            )
            .overlay(
                RoundedRectangle(cornerRadius: 24, style: .continuous)
                    .strokeBorder(
                        theme.primary.opacity(0.8),
                        style: StrokeStyle(lineWidth: 2, dash: [10, 10])
                    )
            )
            .padding(.horizontal, 24)
        }
        .allowsHitTesting(false)
    }
}

/// Pure extraction helper converting dropped `NSItemProvider`s into a `DroppedPastePayload`.
public enum MainWindowDropExtractor {
    public static func singleImportArchiveURL(from payload: DroppedPastePayload) -> URL? {
        guard payload.filePaths.count == 1 else { return nil }
        let path = payload.filePaths[0]
        var isDirectory: ObjCBool = false
        let isRegularFile = FileManager.default.fileExists(atPath: path, isDirectory: &isDirectory)
            && !isDirectory.boolValue
        guard case let .selectImportArchive(archivePath) = CrossPasteFFI.decideMainWindowDrop(
            hasNonFileContent: false,
            filePaths: payload.filePaths,
            singleFileIsRegular: isRegularFile,
            onImportPage: true,
            allowImportOutsideImportPage: false
        ) else {
            return nil
        }
        return URL(fileURLWithPath: archivePath)
    }

    public static func isEmpty(_ payload: DroppedPastePayload) -> Bool {
        payload.filePaths.isEmpty
            && (payload.text?.isEmpty ?? true)
            && (payload.html?.isEmpty ?? true)
            && (payload.rtf?.isEmpty ?? true)
            && (payload.url?.isEmpty ?? true)
            && (payload.imageBytes?.isEmpty ?? true)
    }

    /// Synchronously initiates all `NSItemProvider` load requests before returning so SwiftUI's
    /// `onDrop` callback never ends data access before reads begin, then delivers the merged
    /// `DroppedPastePayload` once every started load completes.
    @discardableResult
    public static func startExtraction(
        from providers: [NSItemProvider],
        source: String?,
        completion: @escaping @Sendable (DroppedPastePayload) -> Void
    ) -> Bool {
        final class Collector: @unchecked Sendable {
            private let lock = NSLock()
            private var filePathsByIndex: [Int: String] = [:]
            private var directImageBytesByIndex: [Int: Data] = [:]
            private var fallbackImageBytesByIndex: [Int: Data] = [:]
            private var htmlByIndex: [Int: String] = [:]
            private var rtfByIndex: [Int: String] = [:]
            private var urlByIndex: [Int: String] = [:]
            private var textByIndex: [Int: String] = [:]

            func setFilePath(_ path: String, index: Int) {
                lock.lock()
                filePathsByIndex[index] = path
                lock.unlock()
            }

            func setDirectImageBytes(_ data: Data, index: Int) {
                lock.lock()
                directImageBytesByIndex[index] = data
                lock.unlock()
            }

            func setFallbackImageBytes(_ data: Data, index: Int) {
                lock.lock()
                fallbackImageBytesByIndex[index] = data
                lock.unlock()
            }

            func setHtml(_ value: String, index: Int) {
                lock.lock()
                htmlByIndex[index] = value
                lock.unlock()
            }

            func setRtf(_ value: String, index: Int) {
                lock.lock()
                rtfByIndex[index] = value
                lock.unlock()
            }

            func setUrl(_ value: String, index: Int) {
                lock.lock()
                urlByIndex[index] = value
                lock.unlock()
            }

            func setText(_ value: String, index: Int) {
                lock.lock()
                textByIndex[index] = value
                lock.unlock()
            }

            func build(source: String?) -> DroppedPastePayload {
                lock.lock()
                defer { lock.unlock() }
                let orderedFiles = filePathsByIndex
                    .sorted { $0.key < $1.key }
                    .map(\.value)
                let firstImageIndex = Set(directImageBytesByIndex.keys)
                    .union(fallbackImageBytesByIndex.keys)
                    .min()
                let imageBytes = firstImageIndex.flatMap {
                    directImageBytesByIndex[$0] ?? fallbackImageBytesByIndex[$0]
                }
                let html = htmlByIndex.keys.min().flatMap { htmlByIndex[$0] }
                let rtf = rtfByIndex.keys.min().flatMap { rtfByIndex[$0] }
                let urlString = urlByIndex.keys.min().flatMap { urlByIndex[$0] }
                let text = textByIndex.keys.min().flatMap { textByIndex[$0] }
                return DroppedPastePayload(
                    source: source,
                    filePaths: orderedFiles,
                    text: text,
                    html: html,
                    rtf: rtf,
                    url: urlString,
                    imageBytes: imageBytes
                )
            }
        }

        let collector = Collector()
        let group = DispatchGroup()
        var startedAny = false

        for (index, provider) in providers.enumerated() {
            if provider.hasItemConformingToTypeIdentifier(UTType.fileURL.identifier) {
                startedAny = true
                group.enter()
                provider.loadItem(forTypeIdentifier: UTType.fileURL.identifier, options: nil) { item, _ in
                    defer { group.leave() }
                    if let fileURL = decodeURL(from: item), isLocalFileURL(fileURL) {
                        collector.setFilePath(fileURL.path, index: index)
                    }
                }
                continue
            }
            if provider.hasItemConformingToTypeIdentifier(UTType.image.identifier) {
                startedAny = true
                group.enter()
                provider.loadDataRepresentation(forTypeIdentifier: UTType.image.identifier) { data, _ in
                    defer { group.leave() }
                    if let data, !data.isEmpty {
                        collector.setDirectImageBytes(data, index: index)
                    }
                }
                group.enter()
                provider.loadItem(forTypeIdentifier: UTType.image.identifier, options: nil) { item, _ in
                    defer { group.leave() }
                    if let data = item as? Data, !data.isEmpty {
                        collector.setFallbackImageBytes(data, index: index)
                    } else if let image = item as? NSImage, let tiff = image.tiffRepresentation {
                        collector.setFallbackImageBytes(tiff, index: index)
                    } else if let url = item as? URL,
                              isLocalFileURL(url),
                              let data = try? Data(contentsOf: url),
                              !data.isEmpty
                    {
                        collector.setFallbackImageBytes(data, index: index)
                    }
                }
            }
            if provider.hasItemConformingToTypeIdentifier(UTType.html.identifier) {
                startedAny = true
                group.enter()
                provider.loadItem(forTypeIdentifier: UTType.html.identifier, options: nil) { item, _ in
                    defer { group.leave() }
                    if let value = decodeString(from: item), !value.isEmpty {
                        collector.setHtml(value, index: index)
                    }
                }
            }
            if provider.hasItemConformingToTypeIdentifier(UTType.rtf.identifier) {
                startedAny = true
                group.enter()
                provider.loadItem(forTypeIdentifier: UTType.rtf.identifier, options: nil) { item, _ in
                    defer { group.leave() }
                    if let value = decodeString(from: item), !value.isEmpty {
                        collector.setRtf(value, index: index)
                    }
                }
            }
            if provider.hasItemConformingToTypeIdentifier(UTType.url.identifier) {
                startedAny = true
                group.enter()
                provider.loadItem(forTypeIdentifier: UTType.url.identifier, options: nil) { item, _ in
                    defer { group.leave() }
                    if let droppedURL = decodeURL(from: item), !droppedURL.isFileURL {
                        collector.setUrl(droppedURL.absoluteString, index: index)
                    }
                }
            }
            let textType = provider.hasItemConformingToTypeIdentifier(UTType.utf8PlainText.identifier)
                ? UTType.utf8PlainText.identifier
                : UTType.plainText.identifier
            if provider.hasItemConformingToTypeIdentifier(textType) {
                startedAny = true
                group.enter()
                provider.loadItem(forTypeIdentifier: textType, options: nil) { item, _ in
                    defer { group.leave() }
                    if let value = decodeString(from: item), !value.isEmpty {
                        collector.setText(value, index: index)
                    }
                }
            }
        }

        guard startedAny else { return false }
        group.notify(queue: .global(qos: .userInitiated)) {
            completion(collector.build(source: source))
        }
        return true
    }

    /// Returns `true` only for `file://` URLs targeting the local host (empty host or
    /// case-insensitive `localhost`), rejecting remote-host `file://otherhost/...` URLs whose
    /// `.path` would otherwise silently resolve as a local filesystem path.
    public static func isLocalFileURL(_ url: URL) -> Bool {
        guard url.isFileURL else { return false }
        guard let host = url.host, !host.isEmpty else { return true }
        return host.caseInsensitiveCompare("localhost") == .orderedSame
    }

    private static func decodeURL(from item: NSSecureCoding?) -> URL? {
        if let url = item as? URL {
            return url
        }
        if let data = item as? Data, let url = URL(dataRepresentation: data, relativeTo: nil) {
            return url
        }
        if let str = item as? String, let url = URL(string: str) {
            return url
        }
        return nil
    }

    private static func decodeString(from item: NSSecureCoding?) -> String? {
        if let str = item as? String {
            return str
        }
        if let data = item as? Data, let str = String(data: data, encoding: .utf8) {
            return str
        }
        return nil
    }
}

private struct SidebarActionRow: View {
    let title: String
    let icon: CrossPasteIcon
    let selected: Bool
    let compact: Bool
    let tintColor: Color?
    var showBadge: Bool = false
    var isDisabled: Bool = false
    let action: () -> Void

    @Environment(\.crossPasteTheme) private var theme
    @State private var isHovered = false

    private var rowHeight: CGFloat { compact ? 34 : 36 }
    private var iconSize: CGFloat { compact ? 16 : 18 }
    private var fontSize: CGFloat { compact ? 13 : 14 }

    private var foregroundColor: Color {
        if let tintColor { return tintColor }
        return selected ? theme.onPrimaryContainer : theme.onSurfaceVariant
    }

    private var backgroundColor: Color {
        if selected {
            return theme.primaryContainer
        }
        if isHovered && !isDisabled {
            return theme.onSurface.opacity(0.06)
        }
        return Color.clear
    }

    var body: some View {
        Button(action: action) {
            HStack(spacing: 10) {
                ZStack(alignment: .topTrailing) {
                    CrossPasteIconView(icon, size: iconSize)
                        .foregroundStyle(foregroundColor)
                    if showBadge {
                        Circle()
                            .fill(theme.error)
                            .frame(width: 6, height: 6)
                            .offset(x: 2, y: -2)
                    }
                }

                Text(title)
                    .font(theme.font(size: fontSize, weight: selected ? .medium : .regular))
                    .foregroundStyle(foregroundColor)
                    .lineLimit(1)
                    .truncationMode(.tail)

                Spacer(minLength: 0)
            }
            .padding(.horizontal, 12)
            .frame(maxWidth: .infinity)
            .frame(height: rowHeight)
            .background(
                RoundedRectangle(cornerRadius: 8, style: .continuous)
                    .fill(backgroundColor)
            )
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(isDisabled)
        .opacity(isDisabled ? 0.45 : 1.0)
        .onHover { isHovered = $0 }
    }
}
