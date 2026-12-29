import AppKit
import CrossPasteFFI
import SwiftUI

// MARK: - Top Decoration Bar Account Entry

/// Top bar account button mounted left of the notification bell:
/// - Signed out: `account_circle` icon opening the centered email sign-in modal.
/// - Signed in: circular email-initial avatar navigating to the Account page.
struct AccountTopBarButton: View {
    @ObservedObject var localeStore: LocaleStore
    @ObservedObject var accountStore: AccountStore
    let isAccountRouteOpen: Bool
    let onOpenSignIn: () -> Void
    let onOpenAccount: () -> Void

    @Environment(\.crossPasteTheme) private var theme

    var body: some View {
        let snapshot = accountStore.snapshot
        if snapshot.signedIn {
            Button(action: onOpenAccount) {
                ZStack {
                    Circle()
                        .fill(theme.primaryContainer)
                        .frame(width: 26, height: 26)
                        .overlay {
                            if isAccountRouteOpen {
                                Circle()
                                    .stroke(theme.primary, lineWidth: 1.5)
                            }
                        }
                    if let initial = snapshot.avatarInitial, !initial.isEmpty {
                        Text(initial)
                            .font(theme.font(size: 12, weight: .semibold))
                            .foregroundStyle(theme.onPrimaryContainer)
                    } else {
                        CrossPasteIconView(.person, size: 15)
                            .foregroundStyle(theme.onPrimaryContainer)
                    }
                }
                .frame(width: 32, height: 32)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .disabled(isAccountRouteOpen)
            .help(snapshot.email ?? localeStore.t("account"))
        } else {
            Button(action: onOpenSignIn) {
                CrossPasteIconView(.accountCircle, size: 20)
                    .foregroundStyle(theme.onSurface)
                    .frame(width: 32, height: 32)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .disabled(!accountStore.isAttached)
            .help(localeStore.t("account_sign_in"))
        }
    }
}

// MARK: - Sign-In & Removed-From-Account Modals

/// Centered in-window modal overlay hosting the two-step email verification login flow and the
/// server-revoked / removed-from-account notice alert.
public struct AccountModalOverlay: View {
    @ObservedObject var localeStore: LocaleStore
    @ObservedObject var accountStore: AccountStore

    @Environment(\.crossPasteTheme) private var theme

    public init(localeStore: LocaleStore, accountStore: AccountStore) {
        self.localeStore = localeStore
        self.accountStore = accountStore
    }

    public var body: some View {
        if accountStore.isSignInModalVisible {
            modalContainer(onDismiss: { accountStore.closeSignInModal() }) {
                EmailSignInSheet(
                    localeStore: localeStore,
                    accountStore: accountStore
                )
            }
        } else if accountStore.snapshot.removedFromAccount {
            modalContainer(onDismiss: { accountStore.dismissRemovedNotice() }) {
                AccountRemovedNoticeSheet(
                    localeStore: localeStore,
                    onDismiss: { accountStore.dismissRemovedNotice() }
                )
            }
        }
    }

    private func modalContainer<Content: View>(
        onDismiss: @escaping () -> Void,
        @ViewBuilder content: () -> Content
    ) -> some View {
        ZStack {
            Color.black.opacity(theme.isDark ? 0.55 : 0.32)
                .ignoresSafeArea()
                .contentShape(Rectangle())
                .onTapGesture(perform: onDismiss)

            content()
                .clipShape(RoundedRectangle(cornerRadius: CrossPasteUISize.xLarge, style: .continuous))
                .overlay(
                    RoundedRectangle(cornerRadius: CrossPasteUISize.xLarge, style: .continuous)
                        .stroke(
                            theme.outlineVariant.opacity(theme.isDark ? 0.6 : 0.35),
                            lineWidth: 1
                        )
                )
                .shadow(color: Color.black.opacity(theme.isDark ? 0.55 : 0.18), radius: 24, x: 0, y: 10)
        }
        .transition(.opacity)
        .zIndex(52)
    }
}

private struct EmailSignInSheet: View {
    @ObservedObject var localeStore: LocaleStore
    @ObservedObject var accountStore: AccountStore

    @Environment(\.crossPasteTheme) private var theme
    @FocusState private var emailFieldFocused: Bool
    @FocusState private var codeFieldFocused: Bool
    @State private var isBackHovered = false
    @State private var isCloseHovered = false

    private var emailBinding: Binding<String> {
        Binding(
            get: { accountStore.emailInput },
            set: { accountStore.updateEmailInput($0) }
        )
    }

    private var codeBinding: Binding<String> {
        Binding(
            get: { accountStore.codeInput },
            set: { accountStore.updateCodeInput($0) }
        )
    }

    var body: some View {
        VStack(alignment: .leading, spacing: CrossPasteUISize.medium) {
            // Top bar with optional Back button and always-available Close button
            HStack(spacing: CrossPasteUISize.tiny) {
                if accountStore.emailStep == .codeInput {
                    Button {
                        accountStore.backToEmailInput()
                    } label: {
                        CrossPasteIconView(.arrowBack, size: 18)
                            .foregroundStyle(theme.onSurfaceVariant)
                            .frame(width: 30, height: 30)
                            .background(
                                Circle()
                                    .fill(isBackHovered ? theme.onSurface.opacity(0.08) : Color.clear)
                            )
                            .contentShape(Circle())
                    }
                    .buttonStyle(.plain)
                    .onHover { isBackHovered = $0 }
                    .help(localeStore.t("back"))
                }
                Spacer()
                Button {
                    accountStore.closeSignInModal()
                } label: {
                    CrossPasteIconView(.close, size: 18)
                        .foregroundStyle(theme.onSurfaceVariant)
                        .frame(width: 30, height: 30)
                        .background(
                            Circle()
                                .fill(isCloseHovered ? theme.onSurface.opacity(0.08) : Color.clear)
                        )
                        .contentShape(Circle())
                }
                .buttonStyle(.plain)
                .onHover { isCloseHovered = $0 }
                .help(localeStore.t("close"))
            }

            switch accountStore.emailStep {
            case .emailInput:
                emailInputStep
            case .codeInput:
                codeInputStep
            }

            if let error = accountStore.signInError, !error.isEmpty {
                Text(error)
                    .font(theme.font(size: 12, weight: .regular))
                    .foregroundStyle(theme.error)
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
        .padding(CrossPasteUISize.large2X)
        .frame(width: 380)
        .background(theme.surface)
        .onAppear {
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.05) {
                if accountStore.emailStep == .emailInput {
                    emailFieldFocused = true
                } else {
                    codeFieldFocused = true
                }
            }
        }
        .onChange(of: accountStore.emailStep) { _, nextStep in
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.05) {
                if nextStep == .emailInput {
                    codeFieldFocused = false
                    emailFieldFocused = true
                } else {
                    emailFieldFocused = false
                    codeFieldFocused = true
                }
            }
        }
        .onExitCommand {
            accountStore.closeSignInModal()
        }
    }

    private var emailInputStep: some View {
        VStack(alignment: .leading, spacing: CrossPasteUISize.medium) {
            HStack(spacing: CrossPasteUISize.small) {
                ZStack {
                    RoundedRectangle(cornerRadius: 10, style: .continuous)
                        .fill(theme.primaryContainer)
                        .frame(width: 36, height: 36)
                    CrossPasteIconView(.mail, size: 20)
                        .foregroundStyle(theme.onPrimaryContainer)
                }
                Text(localeStore.t("account_email_sign_in_title"))
                    .font(theme.font(size: 18, weight: .semibold))
                    .foregroundStyle(theme.onSurface)
            }

            Text(localeStore.t("account_email_sign_in_message"))
                .font(theme.font(size: 13, weight: .regular))
                .foregroundStyle(theme.onSurfaceVariant)
                .fixedSize(horizontal: false, vertical: true)

            TextField(localeStore.t("account_email_placeholder"), text: emailBinding)
                .textFieldStyle(.plain)
                .font(theme.font(size: 14, weight: .regular))
                .foregroundStyle(theme.onSurface)
                .focused($emailFieldFocused)
                .disabled(accountStore.signInBusy)
                .padding(.horizontal, 12)
                .frame(height: 40)
                .background(
                    RoundedRectangle(cornerRadius: 10, style: .continuous)
                        .fill(theme.surfaceContainer)
                )
                .overlay(
                    RoundedRectangle(cornerRadius: 10, style: .continuous)
                        .stroke(
                            accountStore.signInError != nil
                                ? theme.error
                                : (emailFieldFocused ? theme.primary : theme.outlineVariant),
                            lineWidth: emailFieldFocused || accountStore.signInError != nil ? 1.5 : 1
                        )
                )
                .onSubmit {
                    if accountStore.isEmailInputValid && !accountStore.signInBusy {
                        accountStore.sendEmailCode(isResend: false)
                    }
                }

            HStack {
                Spacer()
                CrossPasteDialogButton(
                    title: localeStore.t("account_email_send_code"),
                    type: .filled,
                    isEnabled: accountStore.isEmailInputValid && !accountStore.signInBusy,
                    isLoading: accountStore.signInBusy
                ) {
                    accountStore.sendEmailCode(isResend: false)
                }
            }
            .padding(.top, CrossPasteUISize.tiny3X)
        }
    }

    private var codeInputStep: some View {
        VStack(alignment: .leading, spacing: CrossPasteUISize.medium) {
            Text(localeStore.t("account_email_code_title"))
                .font(theme.font(size: 18, weight: .semibold))
                .foregroundStyle(theme.onSurface)

            Text(localeStore.t("account_email_code_sent_to", ["email": accountStore.normalizedEmail]))
                .font(theme.font(size: 13, weight: .regular))
                .foregroundStyle(theme.onSurfaceVariant)
                .fixedSize(horizontal: false, vertical: true)

            // 6-box strictly LTR verification code input (matches PairingV3TrustDeviceSheet style)
            HStack(spacing: 0) {
                ForEach(0..<6, id: \.self) { index in
                    let code = accountStore.codeInput
                    let char = index < code.count
                        ? String(code[code.index(code.startIndex, offsetBy: index)])
                        : ""
                    let isActive = codeFieldFocused && index == min(code.count, 5) && !accountStore.signInBusy
                    let boxShape = RoundedRectangle(
                        cornerRadius: TokenViewMetrics.digitBoxCornerRadius,
                        style: .continuous
                    )
                    ZStack {
                        Text(char)
                            .font(.system(size: 24, weight: .semibold, design: .monospaced))
                            .foregroundStyle(accountStore.signInError != nil ? theme.error : theme.primary)
                        if isActive && char.isEmpty && accountStore.signInError == nil {
                            RoundedRectangle(cornerRadius: 1, style: .continuous)
                                .fill(theme.primary)
                                .frame(width: 2, height: 22)
                        }
                    }
                    .frame(width: 44, height: 50)
                    .background(theme.surfaceContainerHighest)
                    .clipShape(boxShape)
                    .overlay(
                        boxShape.stroke(
                            accountStore.signInError != nil
                                ? theme.error
                                : (isActive ? theme.primary : theme.outlineVariant),
                            lineWidth: isActive || accountStore.signInError != nil ? 1.5 : 1
                        )
                    )
                    if index < 5 {
                        Spacer(minLength: 0)
                    }
                }
            }
            .environment(\.layoutDirection, .leftToRight)
            .opacity(accountStore.signInBusy ? 0.55 : 1.0)
            .background(alignment: .topLeading) {
                TextField("", text: codeBinding)
                    .textFieldStyle(.plain)
                    .focusEffectDisabled()
                    .foregroundStyle(.clear)
                    .tint(.clear)
                    .focused($codeFieldFocused)
                    .frame(width: 1, height: 1)
                    .clipped()
                    .opacity(0.001)
                    .allowsHitTesting(false)
                    .disabled(accountStore.signInBusy)
                    .onSubmit {
                        if accountStore.isCodeInputComplete && !accountStore.signInBusy {
                            accountStore.verifyEmailCode()
                        }
                    }
            }
            .contentShape(Rectangle())
            .onTapGesture {
                if !accountStore.signInBusy {
                    codeFieldFocused = true
                }
            }
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(localeStore.t("account_email_code_label"))

            HStack {
                Button {
                    accountStore.backToEmailInput()
                } label: {
                    Text(localeStore.t("account_email_change"))
                        .font(theme.font(size: 12, weight: .medium))
                        .foregroundStyle(
                            accountStore.signInBusy
                                ? theme.onSurfaceVariant.opacity(0.45)
                                : theme.primary
                        )
                }
                .buttonStyle(.plain)
                .disabled(accountStore.signInBusy)

                Spacer()

                let remaining = accountStore.resendRemainingSeconds
                Button {
                    accountStore.sendEmailCode(isResend: true)
                } label: {
                    Text(
                        remaining > 0
                            ? localeStore.t("account_email_resend_countdown", ["seconds": String(remaining)])
                            : localeStore.t("account_email_resend_code")
                    )
                    .font(theme.font(size: 12, weight: .medium))
                    .foregroundStyle(
                        accountStore.signInBusy || remaining > 0
                            ? theme.onSurfaceVariant.opacity(0.55)
                            : theme.primary
                    )
                }
                .buttonStyle(.plain)
                .disabled(accountStore.signInBusy || remaining > 0)
            }

            HStack {
                Spacer()
                CrossPasteDialogButton(
                    title: localeStore.t("account_sign_in"),
                    type: .filled,
                    isEnabled: accountStore.isCodeInputComplete && !accountStore.signInBusy,
                    isLoading: accountStore.signInBusy
                ) {
                    accountStore.verifyEmailCode()
                }
            }
            .padding(.top, CrossPasteUISize.tiny3X)
        }
    }
}

private struct AccountRemovedNoticeSheet: View {
    @ObservedObject var localeStore: LocaleStore
    let onDismiss: () -> Void
    @Environment(\.crossPasteTheme) private var theme

    var body: some View {
        VStack(alignment: .leading, spacing: CrossPasteUISize.medium) {
            Text(localeStore.t("account_removed_title"))
                .font(theme.font(size: 18, weight: .semibold))
                .foregroundStyle(theme.onSurface)

            Text(localeStore.t("account_removed_message"))
                .font(theme.font(size: 13, weight: .regular))
                .foregroundStyle(theme.onSurfaceVariant)
                .fixedSize(horizontal: false, vertical: true)

            HStack {
                Spacer()
                CrossPasteDialogButton(
                    title: localeStore.t("close"),
                    type: .filled,
                    isEnabled: true,
                    action: onDismiss
                )
            }
        }
        .padding(CrossPasteUISize.large2X)
        .frame(width: 360)
        .background(theme.surface)
        .onExitCommand(perform: onDismiss)
    }
}

// MARK: - Account Management Page (`MainWindowRoute.account`)

public struct AccountView: View {
    @ObservedObject public var localeStore: LocaleStore
    @ObservedObject public var accountStore: AccountStore
    @ObservedObject public var router: MainWindowRouter

    @Environment(\.crossPasteTheme) private var theme
    @State private var devicePendingRemove: AccountDeviceViewModel? = nil
    @State private var confirmingDeleteAccount = false

    public init(
        localeStore: LocaleStore,
        accountStore: AccountStore,
        router: MainWindowRouter
    ) {
        self.localeStore = localeStore
        self.accountStore = accountStore
        self.router = router
    }

    public var body: some View {
        let snapshot = accountStore.snapshot
        ZStack {
            if snapshot.signedIn {
                signedInContent(snapshot: snapshot)
            } else {
                Color.clear
                    .onAppear {
                        leaveAccountPageIfSignedOut()
                    }
            }

            if let target = devicePendingRemove {
                confirmationOverlay(
                    title: localeStore.t("account_device_remove_confirm_title"),
                    message: localeStore.t("account_device_remove_confirm_message"),
                    confirmTitle: localeStore.t("remove"),
                    destructive: true,
                    onCancel: { devicePendingRemove = nil },
                    onConfirm: {
                        let deviceId = target.deviceId
                        devicePendingRemove = nil
                        accountStore.removeDevice(deviceId: deviceId)
                    }
                )
            } else if confirmingDeleteAccount {
                confirmationOverlay(
                    title: localeStore.t("account_delete_confirm_title"),
                    message: localeStore.t("account_delete_confirm_message"),
                    confirmTitle: localeStore.t("account_delete"),
                    destructive: true,
                    onCancel: { confirmingDeleteAccount = false },
                    onConfirm: {
                        confirmingDeleteAccount = false
                        accountStore.deleteAccount()
                    }
                )
            }
        }
        .onAppear {
            accountStore.hasActiveConfirmationDialog = devicePendingRemove != nil || confirmingDeleteAccount
            if accountStore.snapshot.signedIn {
                accountStore.onAccountPageAppear()
            } else {
                leaveAccountPageIfSignedOut()
            }
        }
        .onDisappear {
            accountStore.hasActiveConfirmationDialog = false
            accountStore.onAccountPageDisappear()
        }
        .onChange(of: devicePendingRemove != nil) { _, _ in
            accountStore.hasActiveConfirmationDialog = devicePendingRemove != nil || confirmingDeleteAccount
        }
        .onChange(of: confirmingDeleteAccount) { _, _ in
            accountStore.hasActiveConfirmationDialog = devicePendingRemove != nil || confirmingDeleteAccount
        }
        .onChange(of: accountStore.snapshot.signedIn) { _, signedIn in
            if !signedIn {
                devicePendingRemove = nil
                confirmingDeleteAccount = false
                accountStore.hasActiveConfirmationDialog = false
                leaveAccountPageIfSignedOut()
            }
        }
    }

    private func leaveAccountPageIfSignedOut() {
        if router.currentRoute == .account {
            if router.canNavigateBack {
                router.navigateBack()
            } else {
                router.navigateAndClearStack(to: .devices)
            }
        }
    }

    private func signedInContent(snapshot: AccountSnapshot) -> some View {
        MainWindowScrollView {
            VStack(alignment: .leading, spacing: CrossPasteUISize.tiny) {
                // 1. Sign-in methods
                SettingSectionHeader(title: localeStore.t("account_sign_in_methods"))

                SettingSectionCard {
                    ForEach(Array(snapshot.identities.enumerated()), id: \.offset) { idx, identity in
                        if idx > 0 {
                            SettingRowDivider()
                        }
                        HStack(spacing: CrossPasteUISize.small2X) {
                            ZStack {
                                RoundedRectangle(cornerRadius: 8, style: .continuous)
                                    .fill(Color(argb: theme.iconColors.indigo.bgColor))
                                    .frame(width: 32, height: 32)
                                CrossPasteIconView(.mail, size: 18)
                                    .foregroundStyle(Color(argb: theme.iconColors.indigo.color))
                            }
                            VStack(alignment: .leading, spacing: 2) {
                                Text(localizedProviderName(identity.provider))
                                    .font(theme.font(size: 14, weight: .medium))
                                    .foregroundStyle(theme.onSurface)
                                if let email = identity.email, !email.isEmpty {
                                    Text(email)
                                        .font(theme.font(size: 12, weight: .regular))
                                        .foregroundStyle(theme.onSurfaceVariant)
                                        .textSelection(.enabled)
                                }
                            }
                            Spacer(minLength: 0)
                        }
                        .padding(.horizontal, CrossPasteUISize.medium)
                        .padding(.vertical, 12)
                    }
                }

                // 2. Cloud plan & storage usage
                SettingSectionHeader(
                    title: localeStore.t("account_cloud_plan"),
                    topPadding: CrossPasteUISize.medium
                )

                SettingSectionCard {
                    VStack(alignment: .leading, spacing: CrossPasteUISize.tiny) {
                        HStack(spacing: CrossPasteUISize.small2X) {
                            ZStack {
                                RoundedRectangle(cornerRadius: 8, style: .continuous)
                                    .fill(Color(argb: theme.iconColors.blue.bgColor))
                                    .frame(width: 32, height: 32)
                                CrossPasteIconView(.cloud, size: 18)
                                    .foregroundStyle(Color(argb: theme.iconColors.blue.color))
                            }
                            VStack(alignment: .leading, spacing: 2) {
                                Text(localeStore.t(snapshot.planI18nKey))
                                    .font(theme.font(size: 14, weight: .medium))
                                    .foregroundStyle(theme.onSurface)
                                if let endDate = snapshot.entitlementEndsAtDate, !endDate.isEmpty {
                                    Text(localeStore.t("account_cloud_active_until", ["date": endDate]))
                                        .font(theme.font(size: 12, weight: .regular))
                                        .foregroundStyle(theme.onSurfaceVariant)
                                }
                            }
                            Spacer(minLength: 0)
                            if let usageLabel = snapshot.storageUsageLabel, !usageLabel.isEmpty {
                                Text(usageLabel)
                                    .font(theme.font(size: 12, weight: .medium))
                                    .foregroundStyle(theme.onSurfaceVariant)
                            }
                        }

                        if snapshot.quotaStorageBytes > 0 {
                            GeometryReader { geo in
                                ZStack(alignment: .leading) {
                                    Capsule()
                                        .fill(theme.outlineVariant.opacity(0.45))
                                    Capsule()
                                        .fill(theme.primary)
                                        .frame(width: max(0, geo.size.width * CGFloat(snapshot.storageUsageRatio)))
                                }
                            }
                            .frame(height: 6)
                            .padding(.top, 2)
                        }
                    }
                    .padding(.horizontal, CrossPasteUISize.medium)
                    .padding(.vertical, 12)
                }

                // 3. Active devices
                let devicesHeaderTitle = snapshot.devices.isEmpty
                    ? localeStore.t("devices")
                    : "\(localeStore.t("devices")) (\(snapshot.devices.count)/\(snapshot.maxDevices))"
                SettingSectionHeader(
                    title: devicesHeaderTitle,
                    topPadding: CrossPasteUISize.medium
                )

                if snapshot.refreshing && snapshot.devices.isEmpty {
                    SettingSectionCard {
                        HStack {
                            Spacer()
                            ProgressView()
                                .controlSize(.small)
                            Spacer()
                        }
                        .padding(.vertical, 16)
                    }
                } else if !snapshot.devices.isEmpty {
                    SettingSectionCard {
                        ForEach(Array(snapshot.devices.enumerated()), id: \.element.deviceId) { idx, device in
                            if idx > 0 {
                                SettingRowDivider()
                            }
                            accountDeviceRow(device: device, refreshing: snapshot.refreshing)
                        }
                    }
                }

                VStack(alignment: .leading, spacing: 4) {
                    Text(localeStore.t("account_devices_limit_hint"))
                        .font(theme.font(size: 12, weight: .regular))
                        .foregroundStyle(theme.onSurfaceVariant)
                        .fixedSize(horizontal: false, vertical: true)
                    if !snapshot.devices.isEmpty && !snapshot.canManageDevices {
                        Text(localeStore.t("account_device_manage_owner_only"))
                            .font(theme.font(size: 12, weight: .regular))
                            .foregroundStyle(theme.onSurfaceVariant)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                    if let removeError = accountStore.removeDeviceError, !removeError.isEmpty {
                        Text(removeError)
                            .font(theme.font(size: 12, weight: .regular))
                            .foregroundStyle(theme.error)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                }
                .padding(.horizontal, CrossPasteUISize.tiny)
                .padding(.top, 4)

                // 4. Refresh failure retry banner
                if snapshot.refreshFailed {
                    SettingSectionCard {
                        HStack(spacing: CrossPasteUISize.small2X) {
                            Text(localeStore.t("account_network_error"))
                                .font(theme.font(size: 12, weight: .regular))
                                .foregroundStyle(theme.onSurfaceVariant)
                                .fixedSize(horizontal: false, vertical: true)
                            Spacer(minLength: 8)
                            Button {
                                accountStore.refreshAccountPage()
                            } label: {
                                Text(localeStore.t("retry"))
                                    .font(theme.font(size: 13, weight: .medium))
                                    .foregroundStyle(theme.primary)
                            }
                            .buttonStyle(.plain)
                            .disabled(
                                snapshot.refreshing
                                    || accountStore.deletingAccount
                                    || accountStore.removingDeviceId != nil
                            )
                        }
                        .padding(.horizontal, CrossPasteUISize.medium)
                        .padding(.vertical, 12)
                    }
                    .padding(.top, CrossPasteUISize.small)
                }

                // 5. Sign out & Delete account actions
                VStack(spacing: CrossPasteUISize.small) {
                    SettingSectionCard {
                        Button {
                            accountStore.signOut()
                        } label: {
                            HStack(spacing: CrossPasteUISize.small2X) {
                                CrossPasteIconView(.logout, size: 18)
                                    .foregroundStyle(theme.onSurface)
                                Text(localeStore.t("account_sign_out"))
                                    .font(theme.font(size: 14, weight: .medium))
                                    .foregroundStyle(theme.onSurface)
                                Spacer()
                            }
                            .padding(.horizontal, CrossPasteUISize.medium)
                            .padding(.vertical, 12)
                            .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                        .disabled(accountStore.deletingAccount)

                        if snapshot.canDeleteAccount {
                            SettingRowDivider()
                            Button {
                                accountStore.deleteAccountError = nil
                                confirmingDeleteAccount = true
                            } label: {
                                HStack(spacing: CrossPasteUISize.small2X) {
                                    CrossPasteIconView(.delete, size: 18)
                                        .foregroundStyle(theme.error)
                                    Text(localeStore.t("account_delete"))
                                        .font(theme.font(size: 14, weight: .medium))
                                        .foregroundStyle(theme.error)
                                    Spacer()
                                    if accountStore.deletingAccount {
                                        ProgressView()
                                            .controlSize(.small)
                                    }
                                }
                                .padding(.horizontal, CrossPasteUISize.medium)
                                .padding(.vertical, 12)
                                .contentShape(Rectangle())
                            }
                            .buttonStyle(.plain)
                            .disabled(accountStore.deletingAccount)
                        }
                    }

                    if let deleteError = accountStore.deleteAccountError, !deleteError.isEmpty {
                        Text(deleteError)
                            .font(theme.font(size: 12, weight: .regular))
                            .foregroundStyle(theme.error)
                            .fixedSize(horizontal: false, vertical: true)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .padding(.horizontal, CrossPasteUISize.tiny)
                    }
                }
                .padding(.top, CrossPasteUISize.medium)
            }
            .padding(.horizontal, CrossPasteUISize.medium)
            .padding(.bottom, CrossPasteUISize.medium)
        }
    }

    private func accountDeviceRow(device: AccountDeviceViewModel, refreshing: Bool) -> some View {
        HStack(spacing: CrossPasteUISize.small2X) {
            ZStack {
                RoundedRectangle(cornerRadius: 8, style: .continuous)
                    .fill(theme.surfaceContainer)
                    .frame(width: 32, height: 32)
                CrossPasteIconView(device.platformKind.icon, size: 18)
                    .foregroundStyle(theme.onSurfaceVariant)
            }

            VStack(alignment: .leading, spacing: 2) {
                Text(device.name)
                    .font(theme.font(size: 14, weight: .medium))
                    .foregroundStyle(theme.onSurface)
                    .lineLimit(1)
                Text(deviceSubtitle(device))
                    .font(theme.font(size: 12, weight: .regular))
                    .foregroundStyle(theme.onSurfaceVariant)
                    .lineLimit(1)
            }

            Spacer(minLength: 8)

            if device.canRemove && !device.isCurrent {
                if accountStore.removingDeviceId == device.deviceId {
                    ProgressView()
                        .controlSize(.small)
                } else {
                    Button {
                        accountStore.removeDeviceError = nil
                        devicePendingRemove = device
                    } label: {
                        Text(localeStore.t("remove"))
                            .font(theme.font(size: 12, weight: .medium))
                            .foregroundStyle(theme.error)
                            .padding(.horizontal, 8)
                            .padding(.vertical, 4)
                    }
                    .buttonStyle(.plain)
                    .disabled(
                        accountStore.removingDeviceId != nil
                            || accountStore.deletingAccount
                            || refreshing
                    )
                }
            }
        }
        .padding(.horizontal, CrossPasteUISize.medium)
        .padding(.vertical, 10)
    }

    private func deviceSubtitle(_ device: AccountDeviceViewModel) -> String {
        var parts = [device.platformDisplayName]
        if device.isCurrent {
            parts.append(localeStore.t("this_device"))
        }
        if device.isOwner {
            parts.append(localeStore.t("account_device_owner"))
        }
        return parts.joined(separator: " · ")
    }

    private func localizedProviderName(_ provider: String) -> String {
        switch provider.lowercased() {
        case "apple": return "Apple"
        case "google": return "Google"
        case "email": return localeStore.t("account_provider_email")
        default: return provider
        }
    }

    private func confirmationOverlay(
        title: String,
        message: String,
        confirmTitle: String,
        destructive: Bool,
        onCancel: @escaping () -> Void,
        onConfirm: @escaping () -> Void
    ) -> some View {
        ZStack {
            Color.black.opacity(theme.isDark ? 0.5 : 0.28)
                .ignoresSafeArea()
                .contentShape(Rectangle())
                .onTapGesture(perform: onCancel)

            VStack(alignment: .leading, spacing: CrossPasteUISize.medium) {
                Text(title)
                    .font(theme.font(size: 17, weight: .semibold))
                    .foregroundStyle(theme.onSurface)

                Text(message)
                    .font(theme.font(size: 13, weight: .regular))
                    .foregroundStyle(theme.onSurfaceVariant)
                    .fixedSize(horizontal: false, vertical: true)

                HStack(spacing: CrossPasteUISize.tiny) {
                    Spacer()
                    CrossPasteDialogButton(
                        title: localeStore.t("cancel"),
                        type: .text,
                        isEnabled: true,
                        action: onCancel
                    )
                    CrossPasteDialogButton(
                        title: confirmTitle,
                        type: destructive ? .error : .filled,
                        isEnabled: true,
                        action: onConfirm
                    )
                }
            }
            .padding(CrossPasteUISize.large2X)
            .frame(width: 360)
            .background(theme.surface)
            .clipShape(RoundedRectangle(cornerRadius: CrossPasteUISize.xLarge, style: .continuous))
            .overlay(
                RoundedRectangle(cornerRadius: CrossPasteUISize.xLarge, style: .continuous)
                    .stroke(theme.outlineVariant.opacity(theme.isDark ? 0.6 : 0.35), lineWidth: 1)
            )
            .shadow(color: Color.black.opacity(theme.isDark ? 0.5 : 0.16), radius: 22, x: 0, y: 10)
        }
        .zIndex(60)
    }
}
