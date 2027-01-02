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
            hasCloudEntitlement: false,
            entitlementEndsAtDate: nil,
            entitlementRemainingDays: nil,
            usedBytes: 0,
            quotaStorageBytes: 0,
            quotaRetentionDays: 0,
            quotaMaxItemBytes: 0,
            storageUsageLabel: nil,
            storageUsageRatio: 0.0,
            cloudSyncLinkStatus: .inactive,
            cloudSyncLinkStatusI18nKey: "cloud_sync_status_inactive",
            subscriptionActionI18nKey: nil,
            cloudSyncAlert: nil,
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
    public func accountDismissCloudSyncAlert() throws {}
    public func accountCheckSessionIfDue() throws {}
    public func ensureCloudOriginalImageLoaded(pasteId: Int64) throws -> Bool { false }
}
