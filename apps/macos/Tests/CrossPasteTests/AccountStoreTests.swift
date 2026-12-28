import CrossPasteCore
import CrossPasteFFI
import Foundation
import XCTest

@MainActor
final class AccountStoreTests: XCTestCase {
    private func waitUntil(
        timeout: TimeInterval = 2.0,
        condition: @escaping () -> Bool
    ) async {
        let deadline = Date().addingTimeInterval(timeout)
        while !condition() && Date() < deadline {
            try? await Task.sleep(nanoseconds: 10_000_000)
        }
    }

    private func makeSnapshot(
        revision: UInt64,
        signedIn: Bool,
        email: String? = nil,
        removedFromAccount: Bool = false
    ) -> AccountSnapshot {
        AccountSnapshot(
            revision: revision,
            signedIn: signedIn,
            accountId: signedIn ? "acc-1" : nil,
            provider: signedIn ? "email" : nil,
            email: email,
            avatarInitial: email.flatMap { $0.first.map { String($0).uppercased() } },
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
            removedFromAccount: removedFromAccount,
            identities: [],
            canDeleteAccount: signedIn,
            devices: [],
            maxDevices: 5,
            canManageDevices: true,
            refreshing: false,
            refreshFailed: false
        )
    }

    func testAttachAppliesSnapshotsMonotonicallyAndCancelsOnDetach() async {
        let host = FakeAppHost()
        host.accountSnapshot = makeSnapshot(revision: 2, signedIn: true, email: "alice@example.com")

        let store = AccountStore()
        store.attach(host: host)

        XCTAssertTrue(store.isAttached)
        XCTAssertTrue(store.snapshot.signedIn)
        XCTAssertEqual(store.snapshot.avatarInitial, "A")

        // Stale revision 1 must be ignored.
        host.pushAccountSnapshot(makeSnapshot(revision: 1, signedIn: false))
        try? await Task.sleep(nanoseconds: 50_000_000)
        XCTAssertTrue(store.snapshot.signedIn)
        XCTAssertEqual(store.snapshot.revision, 2)

        // Newer revision 3 applies cleanly.
        host.pushAccountSnapshot(makeSnapshot(revision: 3, signedIn: false, removedFromAccount: true))
        await waitUntil { store.snapshot.revision == 3 }
        XCTAssertFalse(store.snapshot.signedIn)
        XCTAssertTrue(store.snapshot.removedFromAccount)

        let handle = host.lastAccountHandle
        store.detach()
        XCTAssertFalse(store.isAttached)
        XCTAssertEqual(handle?.cancelCount, 1)
    }

    func testEmailSignInTwoStepFlowSanitizesUnicodeDigitsAndAutoSubmits() async {
        let host = FakeAppHost()
        host.accountStartHandler = { _ in
            EmailCodeStartOutcome(challengeId: "chg-42", retryAfterSeconds: 45, errorMessage: nil)
        }
        host.accountVerifyHandler = { _, _, code in
            if code == "123456" {
                return AccountActionOutcome(ok: false, stale: false, errorMessage: "Invalid code")
            }
            return AccountActionOutcome(ok: true, stale: false, errorMessage: nil)
        }

        let store = AccountStore()
        store.attach(host: host)
        store.openSignInModal()
        XCTAssertTrue(store.isSignInModalVisible)
        XCTAssertEqual(store.emailStep, .emailInput)

        // Invalid email is rejected locally without calling host.
        store.updateEmailInput("not-an-email")
        store.sendEmailCode()
        XCTAssertNotNil(store.signInError)
        XCTAssertTrue(host.accountStartCalls.isEmpty)

        // Valid mixed-case email with spaces is normalized before calling host.
        store.updateEmailInput("  Alice@Example.COM ")
        store.sendEmailCode()
        await waitUntil { store.emailStep == .codeInput && !store.signInBusy }

        XCTAssertEqual(host.accountStartCalls, ["alice@example.com"])
        XCTAssertEqual(store.normalizedEmail, "alice@example.com")
        XCTAssertEqual(store.challengeId, "chg-42")
        XCTAssertGreaterThan(store.resendRemainingSeconds, 0)

        // Full-width/Unicode digits with spaces are sanitized and auto-submit on 6 digits.
        store.updateCodeInput("１２３-４５６")
        XCTAssertEqual(store.codeInput, "123456")
        await waitUntil { !store.signInBusy && host.accountVerifyCalls.count == 1 }
        XCTAssertEqual(store.signInError, "Invalid code")

        // Re-feeding the exact same failed 6-digit code does NOT re-trigger auto-submit.
        store.updateCodeInput("123456")
        try? await Task.sleep(nanoseconds: 50_000_000)
        XCTAssertEqual(host.accountVerifyCalls.count, 1)

        // Editing below 6 digits resets lastAttemptedCode; entering a valid 6-digit code closes modal.
        store.updateCodeInput("65432")
        store.updateCodeInput("654321")
        await waitUntil { !store.isSignInModalVisible && !store.signInBusy }
        XCTAssertEqual(host.accountVerifyCalls.count, 2)
        XCTAssertEqual(host.accountVerifyCalls.last?.code, "654321")
        XCTAssertEqual(store.emailStep, .emailInput)
        XCTAssertEqual(store.codeInput, "")
    }

    func testBackAndCloseCancelPendingSignInAndDiscardLateResponse() async {
        let gate = DispatchSemaphore(value: 0)
        let host = FakeAppHost()
        host.accountStartHandler = { _ in
            _ = gate.wait(timeout: .now() + 2.0)
            return EmailCodeStartOutcome(challengeId: "chg-late", retryAfterSeconds: 60, errorMessage: nil)
        }

        let store = AccountStore()
        store.attach(host: host)
        store.openSignInModal()
        store.updateEmailInput("bob@example.com")
        store.sendEmailCode()
        XCTAssertTrue(store.signInBusy)

        // Closing while sendEmailCode is in-flight increments generation and cancels pending sign-in.
        store.closeSignInModal()
        XCTAssertFalse(store.isSignInModalVisible)
        XCTAssertFalse(store.signInBusy)

        // Unblock the in-flight response; late result must be discarded.
        gate.signal()
        await waitUntil { host.accountCancelSignInCount == 1 }
        try? await Task.sleep(nanoseconds: 50_000_000)
        XCTAssertEqual(store.emailStep, .emailInput)
        XCTAssertNil(store.challengeId)
    }

    func testAccountManagementActionsAndRouterSidebarRoot() async {
        let host = FakeAppHost()
        host.accountRemoveDeviceHandler = { _ in
            AccountActionOutcome(ok: false, stale: false, errorMessage: "Remove failed")
        }
        host.accountDeleteHandler = {
            AccountActionOutcome(ok: false, stale: false, errorMessage: "Delete failed")
        }

        let store = AccountStore()
        store.attach(host: host)

        store.removeDevice(deviceId: "dev-2")
        await waitUntil { store.removingDeviceId == nil && store.removeDeviceError != nil }
        XCTAssertEqual(host.accountRemoveDeviceIds, ["dev-2"])
        XCTAssertEqual(store.removeDeviceError, "Remove failed")

        store.deleteAccount()
        await waitUntil { !store.deletingAccount && store.deleteAccountError != nil }
        XCTAssertEqual(host.accountDeleteCount, 1)
        XCTAssertEqual(store.deleteAccountError, "Delete failed")

        store.signOut()
        store.dismissRemovedNotice()
        store.checkSessionIfDue()
        await waitUntil {
            host.accountSignOutCount == 1
                && host.accountDismissRemovedCount == 1
                && host.accountCheckSessionCount == 1
        }

        let router = MainWindowRouter(initialRoute: .settings)
        router.navigate(to: .account)
        XCTAssertEqual(router.currentRoute, .account)
        XCTAssertEqual(router.sidebarRoot, .settings)
        XCTAssertTrue(router.canNavigateBack)
    }

    func testNonBlockingAccountActionsExecuteSynchronouslyInStrictUiOrder() async {
        let host = FakeAppHost()
        host.accountStartHandler = { _ in
            EmailCodeStartOutcome(challengeId: "chg-order", retryAfterSeconds: 30, errorMessage: nil)
        }
        host.accountVerifyHandler = { _, _, _ in
            AccountActionOutcome(ok: true, stale: false, errorMessage: nil)
        }

        let store = AccountStore()
        store.attach(host: host)

        // Rapid page leave/enter/retry/sign-out must preserve exact UI order synchronously.
        store.onAccountPageAppear()
        store.onAccountPageDisappear()
        store.onAccountPageAppear()
        store.refreshAccountPage()
        store.signOut()
        XCTAssertEqual(
            host.accountEventLog,
            ["reset", "refresh", "reset", "reset", "refresh", "refresh", "signOut"]
        )

        // Back/cancel must reserve and invalidate synchronously before a delayed verify runs.
        store.openSignInModal()
        store.updateEmailInput("alice@example.com")
        store.sendEmailCode()
        await waitUntil { store.emailStep == .codeInput && !store.signInBusy }

        store.updateCodeInput("111111")
        XCTAssertEqual(host.accountEventLog.last, "beginAttempt:1")
        store.backToEmailInput()
        XCTAssertEqual(host.accountEventLog.last, "cancel")
        XCTAssertTrue(store.isSignInModalVisible)
        XCTAssertEqual(store.emailStep, .emailInput)

        store.sendEmailCode()
        await waitUntil { store.emailStep == .codeInput && !store.signInBusy }
        store.updateCodeInput("654321")
        await waitUntil { !store.isSignInModalVisible && !store.signInBusy }

        let cancelIdx = host.accountEventLog.lastIndex(of: "cancel")
        let beginIdx = host.accountEventLog.lastIndex(of: "beginAttempt:3")
        let verifyIdx = host.accountEventLog.lastIndex(of: "verify:654321")
        XCTAssertNotNil(cancelIdx)
        XCTAssertNotNil(beginIdx)
        XCTAssertNotNil(verifyIdx)
        if let cancelIdx, let beginIdx, let verifyIdx {
            XCTAssertLessThan(cancelIdx, beginIdx)
            XCTAssertLessThan(beginIdx, verifyIdx)
        }
        XCTAssertFalse(host.accountVerifyCalls.contains(where: { $0.code == "111111" }))
    }

    func testCloudAlertDismissalSubscriptionUrlAndOriginalImageDownload() async {
        let host = FakeAppHost()
        let localeStore = LocaleStore()
        let store = AccountStore(localeStore: localeStore)
        store.attach(host: host)

        // Dismissing cloud sync alert executes synchronously on MainActor in strict UI order.
        store.dismissCloudSyncAlert()
        XCTAssertEqual(host.accountDismissAlertCount, 1)
        XCTAssertEqual(host.accountEventLog.last, "dismissAlert")

        // Subscription CTA/URL remains hidden while web subscription pages are unpublished.
        XCTAssertNil(store.subscriptionUrl())

        // Cloud sync settings update offline & clamp auto-upload threshold.
        let settingsStore = SettingsStore(allowOfflineMutations: true)
        _ = settingsStore.update(
            SettingsPatch(
                enableCloudSync: false,
                enableCloudHistoryBackup: true,
                autoDownloadCloudOriginalImage: false,
                cloudAutoUploadMaxSizeMib: 60
            )
        )
        XCTAssertFalse(settingsStore.snapshot.enableCloudSync)
        XCTAssertTrue(settingsStore.snapshot.enableCloudHistoryBackup)
        XCTAssertFalse(settingsStore.snapshot.autoDownloadCloudOriginalImage)
        XCTAssertEqual(settingsStore.snapshot.cloudAutoUploadMaxSizeMib, 60)

        // On-demand original image download invokes FFI off-main-thread and tracks in-flight IDs.
        let historyStore = HistoryStore(localeStore: localeStore)
        var toastMessages: [String] = []
        historyStore.onPushNotification = { msg, _ in toastMessages.append(msg) }
        historyStore.activateSubscription(host: host)

        host.ensureOriginalImageHandler = { _ in false }
        historyStore.downloadCloudOriginalImage(pasteId: 99)
        await waitUntil { !historyStore.downloadingOriginalPasteIds.contains(99) }
        XCTAssertEqual(host.ensureOriginalImageIds, [99])
        XCTAssertEqual(toastMessages.count, 1)

        // Background original-image upgrade refreshes an already-open detail sheet automatically.
        final class UpgradeFlagBox: @unchecked Sendable {
            private let lock = NSLock()
            private var value = false

            func get() -> Bool {
                lock.lock()
                defer { lock.unlock() }
                return value
            }

            func set(_ next: Bool) {
                lock.lock()
                value = next
                lock.unlock()
            }
        }
        let upgradeFlag = UpgradeFlagBox()
        host.detailHandler = { id in
            let isUpgraded = upgradeFlag.get()
            return PasteDetailViewModel(
                id: id,
                createdAtMs: 1_700_000_000_000,
                kind: .image,
                title: "Photo",
                sourceApp: "Photos",
                sourceIconPath: nil,
                fullText: nil,
                html: nil,
                rtf: nil,
                url: nil,
                urlTitle: nil,
                colorArgb: nil,
                imagePath: isUpgraded ? "/tmp/full.png" : "/tmp/preview.cloud_thumb.webp",
                imageWidth: isUpgraded ? 1920 : 320,
                imageHeight: isUpgraded ? 1080 : 180,
                filePaths: [isUpgraded ? "/tmp/full.png" : "/tmp/preview.cloud_thumb.webp"],
                sizeBytes: isUpgraded ? 2_400_000 : 18_000,
                favorite: false,
                isRemote: true,
                tagIds: [],
                cloudOriginalPending: !isUpgraded
            )
        }

        let pendingCard = PasteCardViewModel(
            id: 77,
            createdAtMs: 1_700_000_000_000,
            kind: .image,
            preview: "",
            title: "Photo",
            sourceApp: "Photos",
            sourceIconPath: nil,
            thumbnailPath: "/tmp/preview.cloud_thumb.webp",
            colorArgb: nil,
            fileCount: 1,
            charCount: nil,
            urlTitle: nil,
            urlRaw: nil,
            primaryFileName: "preview.cloud_thumb.webp",
            primaryFilePath: "/tmp/preview.cloud_thumb.webp",
            externalFolderName: nil,
            isRefFiles: false,
            imageWidth: 320,
            imageHeight: 180,
            richBackgroundArgb: nil,
            richPreviewHtml: nil,
            richPreviewRtf: nil,
            sizeBytes: 18_000,
            favorite: false,
            isRemote: true,
            isLoading: false,
            cloudOriginalPending: true
        )
        historyStore.applySnapshot(
            HistorySnapshot(
                revision: 1,
                queryGeneration: 1,
                items: [pendingCard],
                nextCursor: nil,
                hasMore: false
            )
        )
        historyStore.openDetail(pasteId: 77)
        await waitUntil { historyStore.activeDetail?.id == 77 }
        XCTAssertEqual(historyStore.activeDetail?.cloudOriginalPending, true)
        XCTAssertEqual(historyStore.activeDetail?.imagePath, "/tmp/preview.cloud_thumb.webp")

        upgradeFlag.set(true)
        let upgradedCard = PasteCardViewModel(
            id: 77,
            createdAtMs: 1_700_000_000_000,
            kind: .image,
            preview: "",
            title: "Photo",
            sourceApp: "Photos",
            sourceIconPath: nil,
            thumbnailPath: "/tmp/full.png",
            colorArgb: nil,
            fileCount: 1,
            charCount: nil,
            urlTitle: nil,
            urlRaw: nil,
            primaryFileName: "full.png",
            primaryFilePath: "/tmp/full.png",
            externalFolderName: nil,
            isRefFiles: false,
            imageWidth: 1920,
            imageHeight: 1080,
            richBackgroundArgb: nil,
            richPreviewHtml: nil,
            richPreviewRtf: nil,
            sizeBytes: 2_400_000,
            favorite: false,
            isRemote: true,
            isLoading: false,
            cloudOriginalPending: false
        )
        historyStore.applySnapshot(
            HistorySnapshot(
                revision: 2,
                queryGeneration: 1,
                items: [upgradedCard],
                nextCursor: nil,
                hasMore: false
            )
        )
        await waitUntil { historyStore.activeDetail?.cloudOriginalPending == false }
        XCTAssertEqual(historyStore.activeDetail?.imagePath, "/tmp/full.png")
        XCTAssertEqual(historyStore.activeDetail?.filePaths, ["/tmp/full.png"])

        // When a tail item finishes downloading (progress disappears while pending), detail also reloads.
        upgradeFlag.set(false)
        historyStore.openDetail(pasteId: 88)
        await waitUntil { historyStore.activeDetail?.id == 88 }
        XCTAssertEqual(historyStore.activeDetail?.cloudOriginalPending, true)

        historyStore.applySyncProgressSnapshot(
            SyncProgressSnapshot(
                revision: 1,
                items: [PasteSyncProgressItem(pasteId: 88, progress: 0.6)]
            )
        )
        upgradeFlag.set(true)
        historyStore.applySyncProgressSnapshot(SyncProgressSnapshot(revision: 2, items: []))
        await waitUntil { historyStore.activeDetail?.id == 88 && historyStore.activeDetail?.cloudOriginalPending == false }
        XCTAssertEqual(historyStore.activeDetail?.imagePath, "/tmp/full.png")

        historyStore.deactivateSubscription()
    }
}
