import CrossPasteFFI
import Foundation

/// Default test stubs for Windows-only `NetworkProfile` host methods so macOS test probe
/// hosts do not need to duplicate unused boilerplate.
extension AppHostProtocol {
    public func currentNetworkProfile() throws -> NetworkProfileSnapshot {
        NetworkProfileSnapshot(
            revision: 1,
            profile: .unknown,
            mdnsAllowed: nil,
            isLikelyBlocking: false,
            isWarningDismissed: false,
            isWarningDialogVisible: false
        )
    }

    public func subscribeNetworkProfile(
        listener: NetworkProfileListener
    ) throws -> NetworkProfileSubscriptionHandle {
        throw NSError(domain: "CrossPasteTests", code: 0)
    }

    public func refreshNetworkProfile() throws {}
    public func setMainWindowVisible(visible: Bool) throws {}
    public func showNetworkWarning() throws {}
    public func dismissNetworkWarning() throws {}
    public func openNetworkSettings() throws {}
    public func releaseIdleMemory() {}

    public func refreshLaunchAtLogin() throws -> SettingsSnapshot {
        try currentSettings()
    }

    // Default test stubs for Account host methods so unrelated test probe hosts do not need to
    // duplicate unused boilerplate.
    public func currentAccount() throws -> AccountSnapshot {
        AccountSnapshot(
            revision: 0,
            signedIn: false,
            accountId: nil,
            provider: nil,
            email: nil,
            avatarInitial: nil,
            plan: .none,
            planI18nKey: "account_plan_free",
            entitlements: [],
            entitlementEndsAtDate: nil,
            usedBytes: 0,
            quotaStorageBytes: 0,
            storageUsageLabel: nil,
            storageUsageRatio: 0.0,
            removedFromAccount: false,
            identities: [],
            canDeleteAccount: false,
            devices: [],
            maxDevices: 5,
            canManageDevices: true,
            refreshing: false,
            refreshFailed: false
        )
    }

    public func subscribeAccount(listener: AccountListener) throws -> AccountSubscriptionHandle {
        throw NSError(domain: "CrossPasteTests", code: 0)
    }

    public func accountStartEmailCode(email: String) throws -> EmailCodeStartOutcome {
        EmailCodeStartOutcome(challengeId: nil, retryAfterSeconds: 0, errorMessage: nil)
    }

    public func accountBeginSignInAttempt() throws -> UInt64 {
        1
    }

    public func accountVerifyEmailCode(
        email: String,
        challengeId: String,
        code: String,
        attempt: UInt64
    ) throws -> AccountActionOutcome {
        AccountActionOutcome(ok: false, stale: false, errorMessage: nil)
    }

    public func accountCancelPendingSignIn() throws {}
    public func accountRefreshPage() throws {}
    public func accountResetPageState() throws {}

    public func accountRemoveDevice(deviceId: String) throws -> AccountActionOutcome {
        AccountActionOutcome(ok: false, stale: false, errorMessage: nil)
    }

    public func accountSignOut() throws {}

    public func accountDelete() throws -> AccountActionOutcome {
        AccountActionOutcome(ok: false, stale: false, errorMessage: nil)
    }

    public func accountDismissRemovedNotice() throws {}
    public func accountCheckSessionIfDue() throws {}

    public func currentCrossmousePromo() throws -> CrossMousePromoSnapshot {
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

    public func subscribeCrossmousePromo(
        listener: CrossMousePromoListener
    ) throws -> CrossMousePromoSubscriptionHandle {
        throw NSError(domain: "CrossPasteTests", code: 0)
    }

    public func markCrossmousePluginsPageViewed() throws -> CrossMousePromoSnapshot {
        try currentCrossmousePromo()
    }

    public func dismissCrossmouseNotice() throws -> CrossMousePromoSnapshot {
        try currentCrossmousePromo()
    }

    public func completeCrossmouseNoticeAction() throws -> CrossMousePromoSnapshot {
        try currentCrossmousePromo()
    }

    public func dismissCrossmouseOwnedPrompt() throws -> CrossMousePromoSnapshot {
        try currentCrossmousePromo()
    }

    public func currentOfficialPlugins() throws -> OfficialPluginsSnapshot {
        OfficialPluginsSnapshot(revision: 0, checkingUpdates: false, plugins: [])
    }

    public func subscribeOfficialPlugins(
        listener: OfficialPluginsListener
    ) throws -> OfficialPluginsSubscriptionHandle {
        throw NSError(domain: "CrossPasteTests", code: 0)
    }

    public func refreshOfficialPlugins(force: Bool) throws -> OfficialPluginsSnapshot {
        try currentOfficialPlugins()
    }

    public func installOrUpdateOfficialPlugin(pluginId: String) throws -> OfficialPluginInstallOutcome {
        throw NSError(domain: "CrossPasteTests", code: 0)
    }

    public func cancelOfficialPluginInstall(pluginId: String) throws {}

    public func uninstallOfficialPlugin(
        pluginId: String,
        expectedDirectory: String?
    ) throws -> PluginListSnapshot {
        PluginListSnapshot(revision: 0, pluginsDirectory: "", plugins: [])
    }
}
