import CrossPasteFFI
import Foundation
import SwiftUI

/// Modal overlay presenting Kotlin `MainWindow.kt` `StartupPrompts` → `InstallCliDialog`
/// over the Main Window when `showInstallCliPrompt` is enabled, the CLI symlink probe reports
/// `.notInstalled`, and no higher-priority modal (including `GrantAccessibilityDialog`) is active.
public struct InstallCliModalOverlay: View {
    @ObservedObject public var localeStore: LocaleStore
    @ObservedObject public var settingsStore: SettingsStore
    @ObservedObject public var shortcutsStore: ShortcutsStore
    @ObservedObject public var devicesStore: DevicesStore
    @ObservedObject public var accountStore: AccountStore
    @ObservedObject public var storageStore: StorageStore
    @ObservedObject public var updateStore: UpdateCheckStore
    @ObservedObject public var notificationStore: NotificationStore

    @Environment(\.crossPasteTheme) private var theme

    public init(
        localeStore: LocaleStore,
        settingsStore: SettingsStore,
        shortcutsStore: ShortcutsStore,
        devicesStore: DevicesStore,
        accountStore: AccountStore? = nil,
        storageStore: StorageStore,
        updateStore: UpdateCheckStore,
        notificationStore: NotificationStore
    ) {
        self.localeStore = localeStore
        self.settingsStore = settingsStore
        self.shortcutsStore = shortcutsStore
        self.devicesStore = devicesStore
        self.accountStore = accountStore ?? AccountStore(localeStore: localeStore)
        self.storageStore = storageStore
        self.updateStore = updateStore
        self.notificationStore = notificationStore
    }

    private var hasHigherPriorityModal: Bool {
        shortcutsStore.activeEditingAction != nil
            || devicesStore.activeDialog != nil
            || devicesStore.snapshot.unverifiedDevice != nil
            || accountStore.isSignInModalVisible
            || accountStore.snapshot.removedFromAccount
            || storageStore.isMigrating
            || updateStore.showUpdateDialog
    }

    private var hasBlockingModal: Bool {
        shortcutsStore.showGrantAccessibilityDialog
            || hasHigherPriorityModal
            || settingsStore.isAccessibilityStartupPromptPendingOrShowing(
                hasBlockingModal: hasHigherPriorityModal
            )
    }

    public var body: some View {
        if settingsStore.isShowingInstallCliPrompt(hasBlockingModal: hasBlockingModal) {
            ZStack {
                Color.black.opacity(theme.isDark ? 0.56 : 0.34)
                    .ignoresSafeArea()
                    .contentShape(Rectangle())

                InstallCliDialogView(
                    localeStore: localeStore,
                    notificationStore: notificationStore,
                    onDone: { installed in
                        if installed {
                            settingsStore.markCliToolInstalled()
                        }
                        settingsStore.dismissInstallCliPrompt()
                    }
                )
                .frame(width: 360)
                .background(
                    RoundedRectangle(cornerRadius: 24, style: .continuous)
                        .fill(theme.surfaceContainerHigh)
                )
                .overlay(
                    RoundedRectangle(cornerRadius: 24, style: .continuous)
                        .stroke(theme.outlineVariant, lineWidth: 1)
                )
                .shadow(
                    color: Color.black.opacity(theme.isDark ? 0.45 : 0.18),
                    radius: 24,
                    x: 0,
                    y: 10
                )
                .padding(24)
            }
            .transition(.opacity)
        }
    }
}

/// 1:1 macOS implementation of Kotlin `InstallCliDialog.kt` (`dialogWidth = 360`).
///
/// One-time macOS prompt offering to install the `crosspaste` terminal command
/// (`/usr/local/bin/crosspaste` symlink). Only successful installation or an explicit
/// "Later" dismisses the dialog and clears `showInstallCliPrompt`; cancellation or failure
/// keeps the dialog open so the user can retry.
public struct InstallCliDialogView: View {
    public static let defaultLinkPath = "/usr/local/bin/crosspaste"

    @ObservedObject public var localeStore: LocaleStore
    @ObservedObject public var notificationStore: NotificationStore
    public let installer: @Sendable () -> CliInstallResult
    public let inspector: @Sendable () -> CliToolStatus
    public let onDone: (Bool) -> Void

    @Environment(\.crossPasteTheme) private var theme
    @State private var isInstalling: Bool = false

    public init(
        localeStore: LocaleStore,
        notificationStore: NotificationStore,
        installer: @escaping @Sendable () -> CliInstallResult = { installCliTool() },
        inspector: @escaping @Sendable () -> CliToolStatus = { inspectCliTool(probeShells: false) },
        onDone: @escaping (Bool) -> Void
    ) {
        self.localeStore = localeStore
        self.notificationStore = notificationStore
        self.installer = installer
        self.inspector = inspector
        self.onDone = onDone
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: CrossPasteUISize.medium) {
                CrossPasteIconView(.terminal, size: CrossPasteUISize.xLarge)
                    .foregroundStyle(theme.primary)
                Text(localeStore.t("install_cli_tool"))
                    .font(theme.font(size: 20, weight: .semibold))
                    .foregroundStyle(theme.onSurface)
                Spacer(minLength: 0)
            }
            .padding(.top, CrossPasteUISize.tiny)

            Text(localeStore.t("install_cli_tool_prompt"))
                .font(theme.font(size: 13.5, weight: .regular))
                .foregroundStyle(theme.onSurfaceVariant)
                .lineSpacing(3)
                .fixedSize(horizontal: false, vertical: true)
                .padding(.top, CrossPasteUISize.medium)
                .padding(.bottom, CrossPasteUISize.xLarge)

            HStack(spacing: CrossPasteUISize.tiny) {
                Spacer(minLength: 0)
                CrossPasteDialogButton(
                    title: localeStore.t("later"),
                    type: .text,
                    isEnabled: !isInstalling
                ) {
                    onDone(false)
                }
                CrossPasteDialogButton(
                    title: localeStore.t(isInstalling ? "installing" : "install"),
                    type: .filled,
                    isEnabled: !isInstalling
                ) {
                    performInstall()
                }
            }
        }
        .padding(CrossPasteUISize.xLarge)
    }

    private func performInstall() {
        guard !isInstalling else { return }
        isInstalling = true
        let runInstall = installer
        let runInspect = inspector
        DispatchQueue.global(qos: .userInitiated).async {
            let result = runInstall()
            let linkPath: String = {
                if case .success = result {
                    let inspected = runInspect().linkPath
                    return inspected.isEmpty ? Self.defaultLinkPath : inspected
                }
                return Self.defaultLinkPath
            }()
            Task { @MainActor in
                switch result {
                case .success:
                    notificationStore.pushLocal(
                        title: localeStore.t("cli_tool_installed"),
                        message: linkPath,
                        messageType: .success,
                        durationMs: 3_000
                    )
                    isInstalling = false
                    onDone(true)
                case .cancelled:
                    isInstalling = false
                case .failure:
                    // Keep the dialog (and the one-time flag) so the user can retry;
                    // only success or an explicit "Later" consumes the prompt.
                    notificationStore.pushLocal(
                        title: localeStore.t("install_cli_tool_failed"),
                        messageType: .error,
                        durationMs: 4_000
                    )
                    isInstalling = false
                }
            }
        }
    }
}
