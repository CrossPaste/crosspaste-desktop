import CrossPasteFFI
import Foundation

/// Two-step email verification sign-in flow matching `crosspaste-mobile`.
public enum AccountEmailSignInStep: Equatable, Sendable {
    case emailInput
    case codeInput
}

/// App-scoped observable store for CrossPaste Cloud account sign-in, session snapshot,
/// active devices, and account management actions.
///
/// Follows `docs/rewrite/ui-patterns.md`: strictly GUI-free L2 store using `ManagedSubscription`
/// and `AccountListenerBridge` so views stay pure and all transitions are unit-testable.
@MainActor
public final class AccountStore: ObservableObject {
    @Published public private(set) var snapshot: AccountSnapshot
    @Published public private(set) var isAttached: Bool = false

    // Sign-in modal state
    @Published public var isSignInModalVisible: Bool = false
    @Published public private(set) var emailStep: AccountEmailSignInStep = .emailInput
    @Published public var emailInput: String = ""
    @Published public private(set) var normalizedEmail: String = ""
    @Published public private(set) var challengeId: String? = nil
    @Published public var codeInput: String = ""
    @Published public private(set) var signInBusy: Bool = false
    @Published public private(set) var signInError: String? = nil
    @Published public private(set) var resendRemainingSeconds: Int = 0

    // Account page mutation state
    @Published public private(set) var removingDeviceId: String? = nil
    @Published public var removeDeviceError: String? = nil
    @Published public private(set) var deletingAccount: Bool = false
    @Published public var deleteAccountError: String? = nil

    private weak var localeStore: LocaleStore?
    private var host: AppHostProtocol?
    private let subscription = ManagedSubscription<AccountSubscriptionHandle> { $0.cancel() }
    private var appliedRevision: UInt64 = 0
    private let signInGeneration = AtomicGenerationCounter()
    private var flowGeneration: UInt64 = 0
    private var lastAttemptedCode: String? = nil
    private var resendTargetDate: Date? = nil
    private var countdownTask: Task<Void, Never>?

    public init(
        initialSnapshot: AccountSnapshot = AccountStore.defaultSnapshot(),
        localeStore: LocaleStore? = nil
    ) {
        self.snapshot = initialSnapshot
        self.localeStore = localeStore
    }

    deinit {
        countdownTask?.cancel()
    }

    public nonisolated static func defaultSnapshot() -> AccountSnapshot {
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
            subscriptionActionI18nKey: "account_cloud_upgrade",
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

    public var isEmailInputValid: Bool {
        CrossPasteFFI.accountIsValidEmail(raw: emailInput)
    }

    public var isCodeInputComplete: Bool {
        CrossPasteFFI.accountIsValidEmailCode(code: codeInput)
    }

    public func attach(host: AppHostProtocol) {
        detach()
        self.host = host
        self.isAttached = true
        self.appliedRevision = 0

        if let initial = try? host.currentAccount() {
            applySnapshot(initial)
        }

        let bridge = AccountListenerBridge { [weak self] next in
            self?.applySnapshot(next)
        }
        do {
            try subscription.attach(bridge: bridge) {
                try host.subscribeAccount(listener: bridge)
            }
        } catch {
            // Host may already be shutting down; retain the last known snapshot.
        }
    }

    public func detach() {
        countdownTask?.cancel()
        countdownTask = nil
        subscription.detach()
        host = nil
        isAttached = false
    }

    // MARK: - Sign-in Modal Flow

    public func openSignInModal() {
        resetSignInFlow(cancelPending: false, preserveEmail: false)
        isSignInModalVisible = true
    }

    public func closeSignInModal() {
        let shouldCancel = signInBusy || emailStep != .emailInput
        resetSignInFlow(cancelPending: shouldCancel, preserveEmail: false)
        isSignInModalVisible = false
    }

    public func backToEmailInput() {
        advanceFlowGeneration()
        cancelPendingSignInOnHost()
        stopCountdown()
        signInBusy = false
        signInError = nil
        challengeId = nil
        codeInput = ""
        lastAttemptedCode = nil
        emailStep = .emailInput
    }

    public func updateEmailInput(_ value: String) {
        guard emailInput != value else { return }
        signInError = nil
        emailInput = value
    }

    public func updateCodeInput(_ raw: String) {
        let sanitized = CrossPasteFFI.accountSanitizeEmailCode(raw: raw)
        if codeInput != sanitized {
            codeInput = sanitized
        }
        signInError = nil
        if sanitized.count < 6 {
            lastAttemptedCode = nil
            return
        }
        if emailStep == .codeInput && !signInBusy && sanitized != lastAttemptedCode {
            verifyEmailCode()
        }
    }

    public func sendEmailCode(isResend: Bool = false) {
        guard !signInBusy else { return }
        if isResend && resendRemainingSeconds > 0 { return }

        let targetEmail = CrossPasteFFI.accountNormalizeEmail(raw: emailInput)
        guard CrossPasteFFI.accountIsValidEmail(raw: targetEmail) else {
            signInError = translate("account_email_invalid")
            return
        }
        guard let activeHost = host else {
            signInError = translate("account_email_send_failed")
            return
        }

        let generation = advanceFlowGeneration()
        let generationCounter = signInGeneration
        signInError = nil
        signInBusy = true

        Task { @MainActor [weak self] in
            let outcome: EmailCodeStartOutcome? = await Task.detached(priority: .userInitiated) {
                guard generationCounter.current == generation else { return nil }
                return try? activeHost.accountStartEmailCode(email: targetEmail)
            }.value

            self?.applySendEmailCodeOutcome(
                generation: generation,
                isResend: isResend,
                targetEmail: targetEmail,
                outcome: outcome
            )
        }
    }

    public func verifyEmailCode() {
        guard !signInBusy, emailStep == .codeInput, let activeChallengeId = challengeId else { return }
        let codeToVerify = CrossPasteFFI.accountSanitizeEmailCode(raw: codeInput)
        guard CrossPasteFFI.accountIsValidEmailCode(code: codeToVerify) else { return }
        // Reserve the Rust sign-in attempt ID synchronously on MainActor before spawning so any
        // subsequent `accountCancelPendingSignIn()` invalidates this attempt even if the worker
        // has not entered Rust yet.
        guard let activeHost = host,
              let attempt = try? activeHost.accountBeginSignInAttempt() else {
            signInError = translate("account_sign_in_failed")
            return
        }

        let targetEmail = CrossPasteFFI.accountNormalizeEmail(raw: normalizedEmail.isEmpty ? emailInput : normalizedEmail)
        let generation = advanceFlowGeneration()
        let generationCounter = signInGeneration
        lastAttemptedCode = codeToVerify
        signInError = nil
        signInBusy = true

        Task { @MainActor [weak self] in
            let outcome: AccountActionOutcome? = await Task.detached(priority: .userInitiated) {
                guard generationCounter.current == generation else { return nil }
                return try? activeHost.accountVerifyEmailCode(
                    email: targetEmail,
                    challengeId: activeChallengeId,
                    code: codeToVerify,
                    attempt: attempt
                )
            }.value

            self?.applyVerifyEmailCodeOutcome(generation: generation, outcome: outcome)
        }
    }

    // MARK: - Account Page Actions

    public func onAccountPageAppear() {
        removeDeviceError = nil
        deleteAccountError = nil
        guard let activeHost = host else { return }
        // Non-blocking FFI calls (atomic/in-memory state + tokio::spawn); run synchronously on
        // MainActor so leave/enter/retry transitions preserve strict UI ordering.
        try? activeHost.accountResetPageState()
        try? activeHost.accountRefreshPage()
    }

    public func onAccountPageDisappear() {
        removeDeviceError = nil
        deleteAccountError = nil
        guard let activeHost = host else { return }
        try? activeHost.accountResetPageState()
    }

    public func refreshAccountPage() {
        removeDeviceError = nil
        guard let activeHost = host else { return }
        try? activeHost.accountRefreshPage()
    }

    public func removeDevice(deviceId: String) {
        guard removingDeviceId == nil, !deletingAccount else { return }
        guard let activeHost = host else {
            removeDeviceError = translate("account_device_remove_failed")
            return
        }
        removingDeviceId = deviceId
        removeDeviceError = nil

        Task { @MainActor [weak self] in
            let outcome: AccountActionOutcome? = await Task.detached(priority: .userInitiated) {
                try? activeHost.accountRemoveDevice(deviceId: deviceId)
            }.value

            guard let self else { return }
            self.removingDeviceId = nil
            guard let outcome else {
                self.removeDeviceError = self.translate("account_device_remove_failed")
                return
            }
            if !outcome.ok {
                self.removeDeviceError = outcome.errorMessage ?? self.translate("account_device_remove_failed")
            }
        }
    }

    public func signOut() {
        guard !deletingAccount else { return }
        removeDeviceError = nil
        deleteAccountError = nil
        guard let activeHost = host else { return }
        // `accountSignOut` resets page state synchronously in Rust and spawns the remote revoke
        // on Tokio; calling it synchronously preserves ordering with subsequent page transitions.
        try? activeHost.accountSignOut()
    }

    public func deleteAccount() {
        guard !deletingAccount else { return }
        guard let activeHost = host else {
            deleteAccountError = translate("account_delete_failed")
            return
        }
        deletingAccount = true
        deleteAccountError = nil

        Task { @MainActor [weak self] in
            let outcome: AccountActionOutcome? = await Task.detached(priority: .userInitiated) {
                try? activeHost.accountDelete()
            }.value

            guard let self else { return }
            self.deletingAccount = false
            guard let outcome else {
                self.deleteAccountError = self.translate("account_delete_failed")
                return
            }
            if !outcome.ok {
                self.deleteAccountError = outcome.errorMessage ?? self.translate("account_delete_failed")
            }
        }
    }

    public func dismissRemovedNotice() {
        guard let activeHost = host else { return }
        try? activeHost.accountDismissRemovedNotice()
    }

    public func dismissCloudSyncAlert() {
        guard let activeHost = host else { return }
        // Non-blocking in-memory dismissal in Rust; run synchronously on MainActor to preserve UI order.
        try? activeHost.accountDismissCloudSyncAlert()
    }

    public func subscriptionUrl() -> URL? {
        let locale = localeStore?.snapshot.locale ?? "en"
        return URL(string: CrossPasteFFI.crosspasteCloudSubscriptionUrl(localeCode: locale))
    }

    public func checkSessionIfDue() {
        guard let activeHost = host else { return }
        try? activeHost.accountCheckSessionIfDue()
    }

    // MARK: - Private

    private func applySendEmailCodeOutcome(
        generation: UInt64,
        isResend: Bool,
        targetEmail: String,
        outcome: EmailCodeStartOutcome?
    ) {
        guard flowGeneration == generation else { return }
        signInBusy = false

        guard let outcome else {
            signInError = translate("account_email_send_failed")
            return
        }
        if let newChallengeId = outcome.challengeId {
            emailInput = targetEmail
            normalizedEmail = targetEmail
            challengeId = newChallengeId
            codeInput = ""
            lastAttemptedCode = nil
            emailStep = .codeInput
            startCountdown(seconds: max(1, Int(outcome.retryAfterSeconds)))
        } else {
            if isResend && outcome.retryAfterSeconds > 0 {
                startCountdown(seconds: Int(outcome.retryAfterSeconds))
            }
            signInError = outcome.errorMessage ?? translate("account_email_send_failed")
        }
    }

    private func applyVerifyEmailCodeOutcome(generation: UInt64, outcome: AccountActionOutcome?) {
        guard flowGeneration == generation else { return }
        signInBusy = false

        guard let outcome else {
            signInError = translate("account_sign_in_failed")
            return
        }
        if outcome.ok {
            resetSignInFlow(cancelPending: false, preserveEmail: false)
            isSignInModalVisible = false
        } else if !outcome.stale {
            signInError = outcome.errorMessage ?? translate("account_sign_in_failed")
        }
    }

    private func applySnapshot(_ next: AccountSnapshot) {
        if next.revision < appliedRevision {
            return
        }
        appliedRevision = next.revision
        snapshot = next
        if next.signedIn && isSignInModalVisible {
            resetSignInFlow(cancelPending: false, preserveEmail: false)
            isSignInModalVisible = false
        }
    }

    private func resetSignInFlow(cancelPending: Bool, preserveEmail: Bool) {
        advanceFlowGeneration()
        if cancelPending {
            cancelPendingSignInOnHost()
        }
        stopCountdown()
        signInBusy = false
        signInError = nil
        emailStep = .emailInput
        if !preserveEmail {
            emailInput = ""
            normalizedEmail = ""
        }
        challengeId = nil
        codeInput = ""
        lastAttemptedCode = nil
    }

    @discardableResult
    private func advanceFlowGeneration() -> UInt64 {
        let next = signInGeneration.advance()
        flowGeneration = next
        return next
    }

    private func cancelPendingSignInOnHost() {
        guard let activeHost = host else { return }
        // Non-blocking atomic bump in Rust; run synchronously on MainActor before any subsequent
        // verifyEmailCode task can start so a late cancel never invalidates a newer sign-in.
        try? activeHost.accountCancelPendingSignIn()
    }

    private func startCountdown(seconds: Int) {
        stopCountdown()
        guard seconds > 0 else {
            resendRemainingSeconds = 0
            return
        }
        let target = Date().addingTimeInterval(TimeInterval(seconds))
        resendTargetDate = target
        resendRemainingSeconds = seconds
        countdownTask = Task { @MainActor [weak self] in
            while !Task.isCancelled {
                guard let self, let target = self.resendTargetDate else { break }
                let remaining = max(0, Int(ceil(target.timeIntervalSinceNow)))
                self.resendRemainingSeconds = remaining
                if remaining <= 0 {
                    self.resendTargetDate = nil
                    break
                }
                try? await Task.sleep(nanoseconds: 500_000_000)
            }
        }
    }

    private func stopCountdown() {
        countdownTask?.cancel()
        countdownTask = nil
        resendTargetDate = nil
        resendRemainingSeconds = 0
    }

    private func translate(_ key: String) -> String {
        localeStore?.t(key) ?? translateForLocale(locale: "en", key: key, args: [])
    }
}

private final class AtomicGenerationCounter: @unchecked Sendable {
    private let lock = NSLock()
    private var value: UInt64 = 0

    var current: UInt64 {
        lock.lock()
        defer { lock.unlock() }
        return value
    }

    func advance() -> UInt64 {
        lock.lock()
        defer { lock.unlock() }
        value &+= 1
        return value
    }
}
