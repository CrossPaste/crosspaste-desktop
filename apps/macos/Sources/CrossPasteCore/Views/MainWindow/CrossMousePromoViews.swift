import CrossPasteFFI
import Foundation
import SwiftUI

// MARK: - Lowest-Priority Contextual CrossMouse Discovery Modal

/// Lowest-priority in-window modal presenting the contextual CrossMouse discovery prompt when
/// all host-side eligibility criteria hold and no higher-priority modal is open or pending.
public struct CrossMousePromoModalOverlay: View {
    @ObservedObject public var localeStore: LocaleStore
    @ObservedObject public var settingsStore: SettingsStore
    @ObservedObject public var shortcutsStore: ShortcutsStore
    @ObservedObject public var devicesStore: DevicesStore
    @ObservedObject public var accountStore: AccountStore
    @ObservedObject public var storageStore: StorageStore
    @ObservedObject public var updateStore: UpdateCheckStore
    @ObservedObject public var pluginsStore: PluginsStore
    @ObservedObject public var router: MainWindowRouter
    public let isWindowVisible: Bool

    @Environment(\.crossPasteTheme) private var theme
    @State private var didPresentModal = false

    public init(
        localeStore: LocaleStore,
        settingsStore: SettingsStore,
        shortcutsStore: ShortcutsStore,
        devicesStore: DevicesStore,
        accountStore: AccountStore,
        storageStore: StorageStore,
        updateStore: UpdateCheckStore,
        pluginsStore: PluginsStore,
        router: MainWindowRouter,
        isWindowVisible: Bool = true
    ) {
        self.localeStore = localeStore
        self.settingsStore = settingsStore
        self.shortcutsStore = shortcutsStore
        self.devicesStore = devicesStore
        self.accountStore = accountStore
        self.storageStore = storageStore
        self.updateStore = updateStore
        self.pluginsStore = pluginsStore
        self.router = router
        self.isWindowVisible = isWindowVisible
    }

    private var hasHigherPriorityModal: Bool {
        shortcutsStore.activeEditingAction != nil
            || devicesStore.activeDialog != nil
            || devicesStore.snapshot.unverifiedDevice != nil
            || accountStore.isSignInModalVisible
            || accountStore.snapshot.removedFromAccount
            || storageStore.isMigrating
            || updateStore.showUpdateDialog
            || pluginsStore.pendingEnablePlugin != nil
    }

    private var hasBlockingModal: Bool {
        if !isWindowVisible {
            return true
        }
        let accessibilityBlocked = shortcutsStore.showGrantAccessibilityDialog
            || hasHigherPriorityModal
            || settingsStore.isAccessibilityStartupPromptPendingOrShowing(
                hasBlockingModal: hasHigherPriorityModal
            )
        return accessibilityBlocked
            || settingsStore.isShowingInstallCliPrompt(hasBlockingModal: accessibilityBlocked)
    }

    public var body: some View {
        Group {
            if pluginsStore.crossMousePromo.showContextualModal && !hasBlockingModal {
                ZStack {
                    Color.black.opacity(theme.isDark ? 0.56 : 0.34)
                        .ignoresSafeArea()
                        .contentShape(Rectangle())
                        .onTapGesture {
                            didPresentModal = false
                            pluginsStore.dismissCrossMousePromo(dontShowAgain: false)
                        }

                    VStack(alignment: .leading, spacing: 0) {
                        HStack(alignment: .top, spacing: CrossPasteUISize.medium) {
                            SettingIconBadge(icon: .`extension`, iconColor: theme.iconColors.purple)
                                .padding(.top, 2)
                            Text(localeStore.t("crossmouse_promo_modal_title"))
                                .font(theme.font(size: 18, weight: .semibold))
                                .foregroundStyle(theme.onSurface)
                                .fixedSize(horizontal: false, vertical: true)
                            Spacer(minLength: 0)
                        }

                        Text(localeStore.t("crossmouse_promo_modal_desc"))
                            .font(theme.font(size: 13, weight: .regular))
                            .foregroundStyle(theme.onSurfaceVariant)
                            .lineSpacing(3)
                            .fixedSize(horizontal: false, vertical: true)
                            .padding(.top, CrossPasteUISize.medium)
                            .padding(.bottom, CrossPasteUISize.large)

                        Button {
                            didPresentModal = false
                            pluginsStore.openCrossMouseInstallURL()
                            pluginsStore.dismissCrossMousePromo(dontShowAgain: false)
                            router.navigate(to: .plugins)
                        } label: {
                            Text(localeStore.t("crossmouse_promo_install_trial_cta"))
                                .font(theme.font(size: 13.5, weight: .semibold))
                                .foregroundStyle(theme.onPrimary)
                                .frame(maxWidth: .infinity)
                                .padding(.vertical, 10)
                                .background(
                                    RoundedRectangle(cornerRadius: 12, style: .continuous)
                                        .fill(theme.primary)
                                )
                        }
                        .buttonStyle(.plain)

                        HStack(spacing: CrossPasteUISize.tiny) {
                            CrossPasteDialogButton(
                                title: localeStore.t("crossmouse_promo_dont_show_again"),
                                type: .text
                            ) {
                                didPresentModal = false
                                pluginsStore.dismissCrossMousePromo(dontShowAgain: true)
                            }
                            Spacer(minLength: 0)
                            CrossPasteDialogButton(
                                title: localeStore.t("later"),
                                type: .text
                            ) {
                                didPresentModal = false
                                pluginsStore.dismissCrossMousePromo(dontShowAgain: false)
                            }
                        }
                        .padding(.top, CrossPasteUISize.small2X)
                    }
                    .padding(CrossPasteUISize.xLarge)
                    .frame(width: 368)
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
                .onAppear {
                    didPresentModal = true
                    pluginsStore.markCrossMousePromoShown()
                }
            }
        }
        .onChange(of: pluginsStore.crossMousePromo.showContextualModal) { _, shouldShow in
            if !shouldShow {
                didPresentModal = false
            }
        }
        .onChange(of: isWindowVisible) { _, visible in
            if !visible && didPresentModal {
                didPresentModal = false
                pluginsStore.dismissCrossMousePromo(dontShowAgain: false)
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
        if kind != .none {
            let isOwned = kind == .ownedInstall
            let title = localeStore.t(
                isOwned ? "crossmouse_owned_banner_title" : "crossmouse_discovery_card_title"
            )
            let desc = localeStore.t(
                isOwned ? "crossmouse_owned_banner_desc" : "crossmouse_discovery_card_desc"
            )
            let cta = localeStore.t(
                isOwned ? "crossmouse_owned_install_cta" : "crossmouse_discovery_install_cta"
            )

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
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)

                    Button {
                        if isOwned {
                            pluginsStore.dismissCrossMouseOwnedPrompt()
                        } else {
                            pluginsStore.dismissCrossMousePromo(dontShowAgain: true)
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

                HStack {
                    Spacer(minLength: 0)
                    Button {
                        pluginsStore.openCrossMouseInstallURL()
                        router.navigate(to: .plugins)
                    } label: {
                        Text(cta)
                            .font(theme.font(size: 12.5, weight: .semibold))
                            .foregroundStyle(theme.onPrimary)
                            .padding(.horizontal, 14)
                            .padding(.vertical, 6)
                            .background(Capsule().fill(theme.primary))
                    }
                    .buttonStyle(.plain)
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

/// Persistent non-intrusive CrossMouse entry shown under "Official plugins" on the Plugins page
/// whenever CrossMouse is not yet installed (switches copy automatically for owned buyers).
struct CrossMouseOfficialPluginSection: View {
    @ObservedObject var localeStore: LocaleStore
    @ObservedObject var pluginsStore: PluginsStore

    @Environment(\.crossPasteTheme) private var theme

    var body: some View {
        let kind = pluginsStore.crossMousePromo.pluginsCardKind
        if kind != .none {
            let isOwned = kind == .ownedInstall
            let title = localeStore.t(
                isOwned ? "crossmouse_owned_banner_title" : "crossmouse_discovery_card_title"
            )
            let desc = localeStore.t(
                isOwned ? "crossmouse_owned_banner_desc" : "crossmouse_discovery_card_desc"
            )
            let cta = localeStore.t(
                isOwned ? "crossmouse_owned_install_cta" : "crossmouse_discovery_install_cta"
            )

            SettingSectionHeader(
                title: localeStore.t("crossmouse_official_plugins_section"),
                topPadding: CrossPasteUISize.medium
            )

            SettingSectionCard {
                HStack(spacing: CrossPasteUISize.medium) {
                    SettingIconBadge(icon: .`extension`, iconColor: theme.iconColors.purple)

                    VStack(alignment: .leading, spacing: 3) {
                        Text(title)
                            .font(theme.font(size: 14, weight: .medium))
                            .foregroundStyle(theme.onSurface)
                            .fixedSize(horizontal: false, vertical: true)

                        Text(desc)
                            .font(theme.font(size: 12, weight: .regular))
                            .foregroundStyle(theme.onSurfaceVariant)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)

                    Button {
                        pluginsStore.openCrossMouseInstallURL()
                    } label: {
                        Text(cta)
                            .font(theme.font(size: 12.5, weight: .semibold))
                            .foregroundStyle(theme.onPrimary)
                            .padding(.horizontal, 12)
                            .padding(.vertical, 6)
                            .background(Capsule().fill(theme.primary))
                    }
                    .buttonStyle(.plain)
                }
                .padding(.horizontal, CrossPasteUISize.medium)
                .padding(.vertical, 12)
            }
        }
    }
}
