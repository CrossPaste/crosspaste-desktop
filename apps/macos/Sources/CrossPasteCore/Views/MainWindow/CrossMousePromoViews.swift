import CrossPasteFFI
import Foundation
import SwiftUI

// MARK: - Main Window Top Manual-Close Lightweight CrossMouse Notice

/// Non-blocking, manual-close lightweight notice card anchored at the top of the Main Window
/// (reusing `NotificationToastOverlay`'s compact rounded card language while staying strictly
/// isolated from global `NotificationStore` so Search/History and Paste panels are never affected).
///
/// Defers automatically while the Main Window is hidden/minimized or any pairing confirmation
/// modal, pairing token popup, or higher-priority modal is open — never stealing focus or forcing
/// the Main Window open.
public struct CrossMouseTopNoticeOverlay: View {
    @ObservedObject public var localeStore: LocaleStore
    @ObservedObject public var settingsStore: SettingsStore
    @ObservedObject public var shortcutsStore: ShortcutsStore
    @ObservedObject public var devicesStore: DevicesStore
    @ObservedObject public var accountStore: AccountStore
    @ObservedObject public var storageStore: StorageStore
    @ObservedObject public var updateStore: UpdateCheckStore
    @ObservedObject public var notificationStore: NotificationStore
    @ObservedObject public var pluginsStore: PluginsStore
    @ObservedObject public var router: MainWindowRouter
    public let isWindowVisible: Bool
    public let topPadding: CGFloat

    @Environment(\.crossPasteTheme) private var theme

    public init(
        localeStore: LocaleStore,
        settingsStore: SettingsStore,
        shortcutsStore: ShortcutsStore,
        devicesStore: DevicesStore,
        accountStore: AccountStore,
        storageStore: StorageStore,
        updateStore: UpdateCheckStore,
        notificationStore: NotificationStore,
        pluginsStore: PluginsStore,
        router: MainWindowRouter,
        isWindowVisible: Bool = true,
        topPadding: CGFloat = 36
    ) {
        self.localeStore = localeStore
        self.settingsStore = settingsStore
        self.shortcutsStore = shortcutsStore
        self.devicesStore = devicesStore
        self.accountStore = accountStore
        self.storageStore = storageStore
        self.updateStore = updateStore
        self.notificationStore = notificationStore
        self.pluginsStore = pluginsStore
        self.router = router
        self.isWindowVisible = isWindowVisible
        self.topPadding = topPadding
    }

    private var hasHigherPriorityOverlay: Bool {
        shortcutsStore.activeEditingAction != nil
            || devicesStore.activeDialog != nil
            || devicesStore.snapshot.unverifiedDevice != nil
            || !PairingTokenCardLogic.visibleTokenCardSessions(
                from: devicesStore.snapshot.pairingSessions
            ).isEmpty
            || accountStore.isSignInModalVisible
            || accountStore.snapshot.removedFromAccount
            || accountStore.hasActiveConfirmationDialog
            || notificationStore.showClearConfirmDialog
            || storageStore.isMigrating
            || storageStore.isClearingUntagged
            || storageStore.showClearConfirmDialog
            || storageStore.pendingMigrationPath != nil
            || updateStore.showUpdateDialog
            || pluginsStore.pendingEnablePlugin != nil
            || pluginsStore.pendingUninstallPlugin != nil
    }

    private var isDeferred: Bool {
        if !isWindowVisible || !notificationStore.activeToasts.isEmpty {
            return true
        }
        let accessibilityBlocked = shortcutsStore.showGrantAccessibilityDialog
            || hasHigherPriorityOverlay
            || settingsStore.isAccessibilityStartupPromptPendingOrShowing(
                hasBlockingModal: hasHigherPriorityOverlay
            )
        return accessibilityBlocked
            || settingsStore.isShowingInstallCliPrompt(hasBlockingModal: accessibilityBlocked)
    }

    private var shouldShowNotice: Bool {
        let promo = pluginsStore.crossMousePromo
        return promo.showMainWindowNotice
            && promo.noticeKind != .none
            && !isDeferred
    }

    public var body: some View {
        let visible = shouldShowNotice
        VStack(spacing: 0) {
            if visible {
                noticeCard(
                    kind: pluginsStore.crossMousePromo.noticeKind,
                    isBundled: pluginsStore.crossMousePromo.crossmouseBundled
                )
                .transition(.move(edge: .top).combined(with: .opacity))
            }
        }
        .padding(.top, topPadding)
        .padding(.horizontal, CrossPasteUISize.medium)
        .frame(maxWidth: 396)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
        .animation(.spring(response: 0.28, dampingFraction: 0.88), value: visible)
        .allowsHitTesting(visible)
    }

    private func noticeCard(kind: CrossMousePromoKind, isBundled: Bool) -> some View {
        let isOwned = kind == .ownedInstall
        let titleKey = isOwned ? "crossmouse_notice_owned_title" : "crossmouse_notice_trial_title"
        let descKey = if isOwned {
            isBundled ? "crossmouse_notice_owned_bundled_desc" : "crossmouse_notice_owned_install_desc"
        } else {
            isBundled ? "crossmouse_notice_trial_bundled_desc" : "crossmouse_notice_trial_install_desc"
        }
        let ctaKey = if isOwned {
            isBundled ? "crossmouse_owned_enable_cta" : "crossmouse_owned_install_cta"
        } else {
            isBundled ? "crossmouse_notice_try_cta" : "crossmouse_owned_install_cta"
        }

        return VStack(alignment: .leading, spacing: CrossPasteUISize.small2X) {
            HStack(alignment: .top, spacing: CrossPasteUISize.small2X) {
                SettingIconBadge(
                    icon: .`extension`,
                    iconColor: theme.iconColors.purple,
                    isSmall: true
                )
                .padding(.top, 1)

                VStack(alignment: .leading, spacing: 3) {
                    Text(localeStore.t(titleKey))
                        .font(theme.font(size: 13, weight: .semibold))
                        .foregroundStyle(theme.onSurface)
                        .fixedSize(horizontal: false, vertical: true)

                    Text(localeStore.t(descKey))
                        .font(theme.font(size: 12, weight: .regular))
                        .foregroundStyle(theme.onSurfaceVariant)
                        .fixedSize(horizontal: false, vertical: true)
                }
                .frame(maxWidth: .infinity, alignment: .leading)

                NoticeCloseButton(tooltip: localeStore.t("close")) {
                    pluginsStore.dismissCrossMouseNotice()
                }
                .padding(.top, -4)
                .padding(.trailing, -4)
            }

            HStack {
                Spacer(minLength: 0)
                Button {
                    pluginsStore.completeCrossMouseNoticeAction()
                    router.navigate(to: .plugins)
                    pluginsStore.activateOrInstallCrossMouse()
                } label: {
                    Text(localeStore.t(ctaKey))
                        .font(theme.font(size: 12, weight: .semibold))
                        .foregroundStyle(theme.onPrimary)
                        .padding(.horizontal, 12)
                        .padding(.vertical, 5)
                        .background(Capsule().fill(theme.primary))
                }
                .buttonStyle(.plain)
            }
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
        .background(theme.sectionCardBackground)
        .clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 12, style: .continuous)
                .stroke(isOwned ? theme.primary.opacity(0.32) : theme.outlineVariant, lineWidth: 1)
        )
        .shadow(color: Color.black.opacity(theme.isDark ? 0.45 : 0.14), radius: 12, x: 0, y: 4)
    }
}

private struct NoticeCloseButton: View {
    let tooltip: String
    let action: () -> Void

    @Environment(\.crossPasteTheme) private var theme
    @State private var isHovered = false

    var body: some View {
        Button(action: action) {
            CrossPasteIconView(.close, size: 14)
                .foregroundStyle(isHovered ? theme.onSurface : theme.onSurfaceVariant)
                .frame(width: 28, height: 28)
                .background(
                    Circle()
                        .fill(isHovered ? theme.onSurface.opacity(0.08) : Color.clear)
                )
                .contentShape(Circle())
        }
        .buttonStyle(.plain)
        .help(tooltip)
        .accessibilityLabel(tooltip)
        .onHover { hovering in
            withAnimation(.easeInOut(duration: 0.12)) {
                isHovered = hovering
            }
        }
    }
}

// MARK: - Devices Screen Utility / Discovery Banner Card

/// Compact non-intrusive CrossMouse card displayed in the Devices screen:
/// - `.ownedInstall`: lightweight utility prompt for signed-in buyers ("You already own CrossMouse").
/// - `.trialDiscovery`: subtle multi-desktop discovery card for eligible non-buyers.
struct CrossMouseDevicesBannerCard: View {
    @ObservedObject var localeStore: LocaleStore
    @ObservedObject var pluginsStore: PluginsStore
    @ObservedObject var router: MainWindowRouter

    @Environment(\.crossPasteTheme) private var theme

    var body: some View {
        let kind = pluginsStore.crossMousePromo.devicesBannerKind
        let isBundled = pluginsStore.crossMousePromo.crossmouseBundled
        let official = pluginsStore.crossMouseOfficialPlugin
        let isBusy = official?.action == .busy
        let isRetry = official?.action == .retry
        if kind != .none {
            let isOwned = kind == .ownedInstall
            let title = localeStore.t(
                isOwned ? "crossmouse_owned_banner_title" : "crossmouse_discovery_card_title"
            )
            let desc = localeStore.t(
                isOwned
                    ? (isBundled ? "crossmouse_owned_bundled_desc" : "crossmouse_owned_banner_desc")
                    : "crossmouse_discovery_card_desc"
            )
            let cta: String = if isRetry, let label = official?.primaryActionLabel {
                label
            } else if isBundled {
                localeStore.t(
                    isOwned ? "crossmouse_owned_enable_cta" : "crossmouse_bundled_enable_trial_cta"
                )
            } else {
                localeStore.t(
                    isOwned ? "crossmouse_owned_install_cta" : "crossmouse_discovery_install_cta"
                )
            }

            VStack(alignment: .leading, spacing: CrossPasteUISize.small2X) {
                HStack(alignment: .top, spacing: CrossPasteUISize.small2X) {
                    SettingIconBadge(icon: .`extension`, iconColor: theme.iconColors.purple)

                    VStack(alignment: .leading, spacing: 3) {
                        Text(title)
                            .font(theme.font(size: 14, weight: .semibold))
                            .foregroundStyle(isOwned ? theme.onPrimaryContainer : theme.onSurface)
                            .fixedSize(horizontal: false, vertical: true)

                        Text(desc)
                            .font(theme.font(size: 12, weight: .regular))
                            .foregroundStyle(
                                isOwned
                                    ? theme.onPrimaryContainer.opacity(0.85)
                                    : theme.onSurfaceVariant
                            )
                            .fixedSize(horizontal: false, vertical: true)

                        if isBusy, let official {
                            VStack(alignment: .leading, spacing: 4) {
                                if let pct = official.progressPercent {
                                    ProgressView(value: Double(pct), total: 100.0)
                                        .progressViewStyle(.linear)
                                        .tint(theme.primary)
                                } else {
                                    ProgressView()
                                        .progressViewStyle(.linear)
                                        .tint(theme.primary)
                                }
                                if let progressText = official.progressText {
                                    Text(progressText)
                                        .font(theme.font(size: 11.5, weight: .regular))
                                        .foregroundStyle(
                                            isOwned
                                                ? theme.onPrimaryContainer.opacity(0.85)
                                                : theme.onSurfaceVariant
                                        )
                                }
                            }
                            .padding(.top, 4)
                        } else if let errorMsg = official?.errorMessage, !errorMsg.isEmpty {
                            Text(errorMsg)
                                .font(theme.font(size: 11.5, weight: .regular))
                                .foregroundStyle(theme.error)
                                .fixedSize(horizontal: false, vertical: true)
                                .padding(.top, 2)
                        }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)

                    if !isBusy {
                        Button {
                            if isOwned {
                                pluginsStore.dismissCrossMouseOwnedPrompt()
                            } else {
                                pluginsStore.dismissCrossMouseNotice()
                            }
                        } label: {
                            CrossPasteIconView(.close, size: 15)
                                .foregroundStyle(
                                    isOwned
                                        ? theme.onPrimaryContainer.opacity(0.75)
                                        : theme.onSurfaceVariant
                                )
                                .frame(width: 24, height: 24)
                                .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                        .help(localeStore.t("close"))
                        .accessibilityLabel(localeStore.t("close"))
                    }
                }

                HStack(spacing: CrossPasteUISize.small2X) {
                    Spacer(minLength: 0)
                    if isBusy, let official {
                        if official.canCancel {
                            Button {
                                pluginsStore.cancelOfficialPluginInstall(pluginId: official.pluginId)
                            } label: {
                                Text(localeStore.t("cancel"))
                                    .font(theme.font(size: 12.5, weight: .medium))
                                    .foregroundStyle(
                                        isOwned ? theme.onPrimaryContainer : theme.onSurfaceVariant
                                    )
                                    .padding(.horizontal, 10)
                                    .padding(.vertical, 6)
                            }
                            .buttonStyle(.plain)
                        }
                    } else {
                        Button {
                            pluginsStore.completeCrossMouseNoticeAction()
                            router.navigate(to: .plugins)
                            pluginsStore.activateOrInstallCrossMouse()
                        } label: {
                            Text(cta)
                                .font(theme.font(size: 12.5, weight: .semibold))
                                .foregroundStyle(theme.onPrimary)
                                .padding(.horizontal, 14)
                                .padding(.vertical, 6)
                                .background(Capsule().fill(theme.primary))
                        }
                        .buttonStyle(.plain)
                        .disabled(
                            official?.action == .incompatible
                                || official?.action == .installed
                                || official?.action == .starting
                        )
                    }
                }
            }
            .padding(CrossPasteUISize.medium)
            .background(
                RoundedRectangle(cornerRadius: 16, style: .continuous)
                    .fill(isOwned ? theme.primaryContainer : theme.sectionCardBackground)
            )
            .overlay(
                RoundedRectangle(cornerRadius: 16, style: .continuous)
                    .stroke(
                        isOwned ? theme.primary.opacity(0.28) : theme.outlineVariant,
                        lineWidth: 1
                    )
            )
            .padding(.top, CrossPasteUISize.tiny)
        }
    }
}

// MARK: - Plugins Screen Official Plugins Section

/// Persistent official plugins section on the Plugins page showing live install, download
/// progress, SHA-256 verification, retry, enable, open-settings, and update actions.
struct CrossMouseOfficialPluginSection: View {
    @ObservedObject var localeStore: LocaleStore
    @ObservedObject var pluginsStore: PluginsStore

    @Environment(\.crossPasteTheme) private var theme

    private var visibleOfficialPlugins: [OfficialPluginViewModel] {
        pluginsStore.officialPlugins.plugins.filter { item in
            if item.pluginId == PluginsStore.crossMousePluginId
                && !item.installed
                && item.installPhase == .idle
                && pluginsStore.crossMousePromo.pluginsCardKind == .none
            {
                // Avoid flashing trial copy while a signed-in account's entitlements hydrate.
                return false
            }
            return true
        }
    }

    var body: some View {
        let items = visibleOfficialPlugins
        if !items.isEmpty {
            SettingSectionHeader(
                title: localeStore.t("crossmouse_official_plugins_section"),
                topPadding: CrossPasteUISize.medium
            )

            SettingSectionCard {
                ForEach(Array(items.enumerated()), id: \.element.pluginId) { index, item in
                    if index > 0 {
                        SettingRowDivider()
                    }
                    officialPluginRow(item)
                }
            }
        }
    }

    @ViewBuilder
    private func officialPluginRow(_ item: OfficialPluginViewModel) -> some View {
        let isBusy = item.action == .busy
        let isStarting = item.action == .starting
        let isIncompatible = item.action == .incompatible
        let isNonActionable = isIncompatible || item.action == .installed

        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: CrossPasteUISize.medium) {
                SettingIconBadge(icon: .`extension`, iconColor: theme.iconColors.purple)

                VStack(alignment: .leading, spacing: 3) {
                    HStack(spacing: 6) {
                        Text(item.displayName)
                            .font(theme.font(size: 14, weight: .medium))
                            .foregroundStyle(theme.onSurface)
                            .fixedSize(horizontal: false, vertical: true)

                        if let status = item.secondaryStatusText, !status.isEmpty {
                            Text(status)
                                .font(theme.font(size: 11.5, weight: .medium))
                                .foregroundStyle(
                                    item.hasUpdate
                                        ? theme.primary
                                        : (isIncompatible ? theme.error : theme.onSurfaceVariant)
                                )
                                .lineLimit(1)
                        }
                    }

                    if !item.description.isEmpty {
                        Text(item.description)
                            .font(theme.font(size: 12, weight: .regular))
                            .foregroundStyle(theme.onSurfaceVariant)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)

                if isBusy {
                    HStack(spacing: 8) {
                        ProgressView()
                            .controlSize(.small)
                        if item.canCancel {
                            Button {
                                pluginsStore.cancelOfficialPluginInstall(pluginId: item.pluginId)
                            } label: {
                                Text(localeStore.t("cancel"))
                                    .font(theme.font(size: 12, weight: .medium))
                                    .foregroundStyle(theme.onSurfaceVariant)
                                    .padding(.horizontal, 8)
                                    .padding(.vertical, 5)
                            }
                            .buttonStyle(.plain)
                        }
                    }
                } else if isStarting {
                    HStack(spacing: 6) {
                        ProgressView()
                            .controlSize(.small)
                        Text(item.primaryActionLabel)
                            .font(theme.font(size: 12, weight: .medium))
                            .foregroundStyle(theme.onSurfaceVariant)
                    }
                } else {
                    Button {
                        pluginsStore.performOfficialPluginPrimaryAction(item)
                    } label: {
                        Text(item.primaryActionLabel)
                            .font(theme.font(size: 12.5, weight: .semibold))
                            .foregroundStyle(
                                isNonActionable ? theme.onSurfaceVariant : theme.onPrimary
                            )
                            .padding(.horizontal, 12)
                            .padding(.vertical, 6)
                            .background(
                                Capsule().fill(
                                    isNonActionable
                                        ? theme.onSurface.opacity(0.10)
                                        : theme.primary
                                )
                            )
                    }
                    .buttonStyle(.plain)
                    .disabled(isNonActionable)
                }
            }

            if isBusy {
                VStack(alignment: .leading, spacing: 4) {
                    if let pct = item.progressPercent {
                        ProgressView(value: Double(pct), total: 100.0)
                            .progressViewStyle(.linear)
                            .tint(theme.primary)
                    } else {
                        ProgressView()
                            .progressViewStyle(.linear)
                            .tint(theme.primary)
                    }
                    if let progressText = item.progressText {
                        Text(progressText)
                            .font(theme.font(size: 11.5, weight: .regular))
                            .foregroundStyle(theme.onSurfaceVariant)
                    }
                }
                .padding(.leading, 46)
            } else if let errorMsg = item.errorMessage, !errorMsg.isEmpty {
                Text(errorMsg)
                    .font(theme.font(size: 11.5, weight: .regular))
                    .foregroundStyle(theme.error)
                    .fixedSize(horizontal: false, vertical: true)
                    .padding(.leading, 46)
            }
        }
        .padding(.horizontal, CrossPasteUISize.medium)
        .padding(.vertical, 12)
    }
}
