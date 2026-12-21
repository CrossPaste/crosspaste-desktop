import AppKit
import CrossPasteFFI
import SwiftUI

// MARK: - Dialogs (`CurrentDeviceDialog`, `AddDeviceDialog`, `EditNoteDialog`, `RemoveDeviceDialog`)

/// Centered in-window modal overlay with scrim backdrop matching Kotlin Compose `Dialog` /
/// `AlertDialog`: clicking outside the card dismisses when `dismissOnClickOutside` is enabled.
public struct DevicesModalOverlay: View {
    @ObservedObject var localeStore: LocaleStore
    @ObservedObject var devicesStore: DevicesStore

    @Environment(\.crossPasteTheme) private var theme
    @State private var pairingDismissNonce = 0

    public init(localeStore: LocaleStore, devicesStore: DevicesStore) {
        self.localeStore = localeStore
        self.devicesStore = devicesStore
    }

    public var body: some View {
        if let unverified = devicesStore.snapshot.unverifiedDevice {
            modalContainer(
                dismissOnClickOutside: true,
                cornerRadius: 28,
                showBorder: theme.isDark,
                onDismiss: {
                    pairingDismissNonce &+= 1
                }
            ) {
                PairingV3TrustDeviceSheet(
                    localeStore: localeStore,
                    devicesStore: devicesStore,
                    device: unverified,
                    dismissNonce: pairingDismissNonce
                )
                .id(unverified.appInstanceId)
            }
        } else if let dialog = devicesStore.activeDialog {
            modalContainer(
                dismissOnClickOutside: true,
                onDismiss: { devicesStore.activeDialog = nil }
            ) {
                switch dialog {
                case .currentDevice:
                    CurrentDeviceSheet(
                        localeStore: localeStore,
                        localDevice: devicesStore.snapshot.localDevice,
                        onDismiss: { devicesStore.activeDialog = nil }
                    )
                case .addDevice:
                    AddDeviceSheet(
                        localeStore: localeStore,
                        devicesStore: devicesStore,
                        onDismiss: { devicesStore.activeDialog = nil }
                    )
                case let .editNote(device):
                    EditNoteSheet(
                        localeStore: localeStore,
                        devicesStore: devicesStore,
                        device: device,
                        onDismiss: { devicesStore.activeDialog = nil }
                    )
                case let .removeDevice(device):
                    RemoveDeviceSheet(
                        localeStore: localeStore,
                        devicesStore: devicesStore,
                        device: device,
                        onDismiss: { devicesStore.activeDialog = nil }
                    )
                }
            }
        }
    }

    private func modalContainer<Content: View>(
        dismissOnClickOutside: Bool,
        cornerRadius: CGFloat = CrossPasteUISize.xLarge,
        showBorder: Bool = true,
        onDismiss: @escaping () -> Void,
        @ViewBuilder content: () -> Content
    ) -> some View {
        ZStack {
            Color.black.opacity(theme.isDark ? 0.55 : 0.32)
                .ignoresSafeArea()
                .contentShape(Rectangle())
                .onTapGesture {
                    if dismissOnClickOutside {
                        onDismiss()
                    }
                }

            content()
                .clipShape(RoundedRectangle(cornerRadius: cornerRadius, style: .continuous))
                .overlay(
                    RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
                        .stroke(
                            showBorder
                                ? theme.outlineVariant.opacity(theme.isDark ? 0.6 : 0.35)
                                : Color.clear,
                            lineWidth: showBorder ? 1 : 0
                        )
                )
                .shadow(color: Color.black.opacity(theme.isDark ? 0.55 : 0.18), radius: 24, x: 0, y: 10)
        }
        .transition(.opacity)
        .zIndex(50)
    }
}

struct CurrentDeviceSheet: View {
    @ObservedObject var localeStore: LocaleStore
    let localDevice: LocalDeviceViewModel
    let onDismiss: () -> Void
    @Environment(\.crossPasteTheme) private var theme
    @State private var isCloseHovered = false

    var body: some View {
        let unknown = localeStore.t("unknown")
        let rows: [(String, String)] = [
            (localeStore.t("device_name"), localDevice.deviceName),
            (localeStore.t("user_name"), localDevice.userName),
            (localeStore.t("app_version"), localDevice.appVersion),
            (localeStore.t("device_id"), localDevice.deviceId),
            (localeStore.t("os"), "\(localDevice.platformDisplayName) \(localDevice.platformVersion)"),
            (localeStore.t("arch"), localDevice.arch),
            (localeStore.t("port"), localDevice.port == 0 ? unknown : String(localDevice.port)),
        ]

        VStack(alignment: .leading, spacing: CrossPasteUISize.medium) {
            HStack(spacing: CrossPasteUISize.medium) {
                CrossPasteIconView(.devices, size: CrossPasteUISize.xLarge)
                    .foregroundStyle(theme.primary)
                Text(localeStore.t("current_device"))
                    .font(theme.font(size: 20, weight: .semibold))
                    .foregroundStyle(theme.onSurface)
                Spacer()
                Button(action: onDismiss) {
                    CrossPasteIconView(.close, size: 18)
                        .foregroundStyle(theme.onSurfaceVariant)
                        .frame(width: 32, height: 32)
                        .background(
                            Circle()
                                .fill(isCloseHovered ? theme.onSurface.opacity(0.08) : Color.clear)
                        )
                        .contentShape(Circle())
                }
                .buttonStyle(.plain)
                .onHover { isCloseHovered = $0 }
            }

            Text(localeStore.t("current_device_desc"))
                .font(theme.font(size: 13, weight: .regular))
                .foregroundStyle(theme.onSurfaceVariant)
                .fixedSize(horizontal: false, vertical: true)

            DeviceInfoCard(
                rows: rows,
                backgroundColor: theme.surfaceContainer,
                showBorder: false
            )
        }
        .padding(CrossPasteUISize.large2X)
        .frame(width: 380)
        .background(theme.surface)
    }
}

private struct AddDeviceSheet: View {
    @ObservedObject var localeStore: LocaleStore
    @ObservedObject var devicesStore: DevicesStore
    let onDismiss: () -> Void
    @Environment(\.crossPasteTheme) private var theme

    @State private var host = ""
    @State private var port = "13129"
    @State private var isLoading = false

    private var isInputValid: Bool {
        Self.isValidHost(host) && Self.validPort(port) != nil
    }

    var body: some View {
        VStack(alignment: .leading, spacing: CrossPasteUISize.xLarge) {
            HStack(spacing: CrossPasteUISize.medium) {
                CrossPasteIconView(.add, size: CrossPasteUISize.xLarge)
                    .foregroundStyle(theme.primary)
                Text(localeStore.t("add_device_manually"))
                    .font(theme.font(size: 20, weight: .semibold))
                    .foregroundStyle(theme.onSurface)
            }

            Text(localeStore.t("add_device_manually_desc"))
                .font(theme.font(size: 13, weight: .regular))
                .foregroundStyle(theme.onSurfaceVariant)
                .fixedSize(horizontal: false, vertical: true)

            VStack(alignment: .leading, spacing: CrossPasteUISize.medium) {
                CrossPasteDialogTextField(
                    label: localeStore.t("ip_or_host"),
                    placeholder: "192.168.0.10 / myhost.local",
                    text: $host,
                    isMonospaced: true,
                    isDisabled: isLoading,
                    onSubmit: submitAddDevice
                )
                .onChange(of: host) { _, next in
                    let sanitized = Self.sanitizeHostInput(next)
                    if sanitized != next {
                        host = sanitized
                    }
                }

                CrossPasteDialogPortField(
                    label: localeStore.t("port"),
                    placeholder: "13129",
                    port: $port,
                    isDisabled: isLoading,
                    onSubmit: submitAddDevice
                )
            }

            HStack(spacing: CrossPasteUISize.tiny) {
                Spacer()
                CrossPasteDialogButton(
                    title: localeStore.t("cancel"),
                    type: .text,
                    isEnabled: !isLoading,
                    action: onDismiss
                )

                CrossPasteDialogButton(
                    title: localeStore.t("confirm"),
                    type: .filled,
                    isEnabled: isInputValid,
                    isLoading: isLoading,
                    action: submitAddDevice
                )
            }
        }
        .padding(CrossPasteUISize.large2X)
        .frame(width: 380)
        .background(theme.surface)
    }

    private func submitAddDevice() {
        guard isInputValid, let portNum = Self.validPort(port), !isLoading else { return }
        let dialedHost = host.trimmingCharacters(in: .whitespacesAndNewlines)
        isLoading = true
        Task {
            let outcome = await devicesStore.addDeviceManually(ip: dialedHost, port: portNum)
            isLoading = false
            if outcome == .added {
                onDismiss()
            }
        }
    }

    private static func sanitizeHostInput(_ raw: String) -> String {
        CrossPasteFFI.sanitizeHostInput(raw: raw)
    }

    private static func isValidHost(_ raw: String) -> Bool {
        CrossPasteFFI.isValidHost(raw: raw)
    }

    private static func validPort(_ raw: String) -> UInt16? {
        CrossPasteFFI.parseValidPort(raw: raw)
    }
}

private struct EditNoteSheet: View {
    @ObservedObject var localeStore: LocaleStore
    @ObservedObject var devicesStore: DevicesStore
    let device: PairedDeviceViewModel
    let onDismiss: () -> Void
    @Environment(\.crossPasteTheme) private var theme

    @State private var note: String

    init(
        localeStore: LocaleStore,
        devicesStore: DevicesStore,
        device: PairedDeviceViewModel,
        onDismiss: @escaping () -> Void
    ) {
        self.localeStore = localeStore
        self.devicesStore = devicesStore
        self.device = device
        self.onDismiss = onDismiss
        self._note = State(initialValue: device.displayName)
    }

    private var isValid: Bool {
        !note.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }

    var body: some View {
        VStack(alignment: .leading, spacing: CrossPasteUISize.xLarge) {
            HStack(spacing: CrossPasteUISize.medium) {
                CrossPasteIconView(.edit, size: CrossPasteUISize.xLarge)
                    .foregroundStyle(theme.primary)
                Text(localeStore.t("nickname_hint"))
                    .font(theme.font(size: 20, weight: .semibold))
                    .foregroundStyle(theme.onSurface)
            }

            Text(localeStore.t("nickname_desc"))
                .font(theme.font(size: 13, weight: .regular))
                .foregroundStyle(theme.onSurfaceVariant)
                .fixedSize(horizontal: false, vertical: true)

            CrossPasteDialogTextField(
                label: localeStore.t("nickname"),
                placeholder: device.noteName ?? device.deviceName,
                text: $note,
                onSubmit: submitNote
            )

            HStack(spacing: CrossPasteUISize.tiny) {
                Spacer()
                CrossPasteDialogButton(
                    title: localeStore.t("cancel"),
                    type: .text,
                    action: onDismiss
                )
                CrossPasteDialogButton(
                    title: localeStore.t("confirm"),
                    type: .filled,
                    isEnabled: isValid,
                    action: submitNote
                )
            }
        }
        .padding(CrossPasteUISize.large2X)
        .frame(width: 380)
        .background(theme.surface)
    }

    private func submitNote() {
        guard isValid else { return }
        devicesStore.updateNoteName(
            appInstanceId: device.appInstanceId,
            noteName: note.trimmingCharacters(in: .whitespacesAndNewlines)
        )
        onDismiss()
    }
}

private struct RemoveDeviceSheet: View {
    @ObservedObject var localeStore: LocaleStore
    @ObservedObject var devicesStore: DevicesStore
    let device: PairedDeviceViewModel
    let onDismiss: () -> Void
    @Environment(\.crossPasteTheme) private var theme

    var body: some View {
        VStack(alignment: .leading, spacing: CrossPasteUISize.xLarge) {
            HStack(spacing: CrossPasteUISize.medium) {
                CrossPasteIconView(.backspace, size: CrossPasteUISize.xLarge)
                    .foregroundStyle(theme.error)
                Text(localeStore.t("remove_device"))
                    .font(theme.font(size: 20, weight: .semibold))
                    .foregroundStyle(theme.onSurface)
            }

            Text("\(device.displayName)\n\n\(localeStore.t("remove_device_confirm_desc"))")
                .font(theme.font(size: 13, weight: .regular))
                .foregroundStyle(theme.onSurfaceVariant)
                .fixedSize(horizontal: false, vertical: true)

            HStack(spacing: CrossPasteUISize.tiny) {
                Spacer()
                CrossPasteDialogButton(
                    title: localeStore.t("cancel"),
                    type: .text,
                    action: onDismiss
                )
                CrossPasteDialogButton(
                    title: localeStore.t("remove_device"),
                    type: .error
                ) {
                    devicesStore.removeDevice(appInstanceId: device.appInstanceId)
                    onDismiss()
                }
            }
        }
        .padding(CrossPasteUISize.large2X)
        .frame(width: 380)
        .background(theme.surface)
    }
}

// MARK: - Pairing v3 Trust Device Dialog (`PairingV3TrustDeviceDialog.kt` 1:1 parity)

struct PairingV3TrustDeviceSheet: View {
    @ObservedObject var localeStore: LocaleStore
    @ObservedObject var devicesStore: DevicesStore
    let device: PairedDeviceViewModel
    var dismissNonce: Int = 0
    @Environment(\.crossPasteTheme) private var theme

    @State private var pinInput = ""
    @State private var isLoading = false
    @State private var uiError: PairingV3UiError?
    @State private var recovery: PairingV3Recovery = .none
    @State private var autoConfirmGate = TokenAutoConfirmGate()
    @FocusState private var pinFieldFocused: Bool

    private var session: PairingSessionViewModel? {
        devicesStore.latestInitiatorSession(for: device.appInstanceId)
    }

    private var hasSession: Bool { session != nil }
    private var isTerminal: Bool { session?.state.isTerminal == true }
    private var pinComplete: Bool { PairingTokenCardLogic.isCompleteAsciiPin(pinInput) }

    private var pinBinding: Binding<String> {
        Binding(
            get: { pinInput },
            set: { newValue in
                pinInput = PairingTokenCardLogic.sanitizePinInput(newValue)
            }
        )
    }

    private var canRetry: Bool {
        recovery != .none && (recovery == .retryStart || hasSession)
    }

    private var showConfirm: Bool {
        !isTerminal && uiError == nil
    }

    private var canSubmit: Bool {
        hasSession && !isTerminal && uiError == nil && recovery == .none && pinComplete
    }

    private var canAutoSubmit: Bool {
        canSubmit && !isLoading
    }

    private var inputLocked: Bool {
        isLoading || !hasSession || uiError != nil || recovery != .none
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            // Title (`PairingV3DialogTitle`: headlineSmall 24pt Regular)
            HStack(spacing: CrossPasteUISize.medium) {
                CrossPasteIconView(.key, size: CrossPasteUISize.xLarge)
                    .foregroundStyle(theme.primary)
                Text(localeStore.t("pairing_v3_enter_pin_title"))
                    .font(theme.font(size: 24, weight: .regular))
                    .foregroundStyle(theme.onSurface)
                    .fixedSize(horizontal: false, vertical: true)
            }
            .padding(.top, 4)

            // Body (`PairingV3DialogBody`: 20pt below title, 24pt item spacing)
            VStack(alignment: .leading, spacing: CrossPasteUISize.xLarge) {
                // Description (`bodyMedium`: 14pt Regular)
                Text(localeStore.t("pairing_v3_enter_pin_desc", ["device": device.displayName]))
                    .font(theme.font(size: 14, weight: .regular))
                    .foregroundStyle(theme.onSurfaceVariant)
                    .fixedSize(horizontal: false, vertical: true)

                // Peer identity row (`DeviceRowContent(style = tokenDeviceStyle)`: flat on dialog bg,
                // `background`-filled 48×48 platform badge, 16pt spacing, trailing monospace fingerprint)
                HStack(spacing: CrossPasteUISize.medium) {
                    DevicePlatformBadge(
                        icon: device.platformKind.icon,
                        tint: theme.infoColor,
                        backgroundColor: theme.background
                    )
                    VStack(alignment: .leading, spacing: 2) {
                        Text(device.displayName)
                            .font(theme.font(size: 15, weight: .semibold))
                            .foregroundStyle(theme.onBackground)
                            .lineLimit(1)
                        Text("\(device.platformDisplayName) \(device.platformVersion)")
                            .font(theme.font(size: 12, weight: .regular))
                            .foregroundStyle(theme.onSurfaceVariant)
                            .lineLimit(1)
                    }
                    Spacer(minLength: 4)
                    if let fingerprint = session?.peerKeyFingerprintDisplay, !fingerprint.isEmpty {
                        Text(fingerprint)
                            .font(.system(size: 12, weight: .medium, design: .monospaced))
                            .foregroundStyle(theme.onSurfaceVariant)
                            .environment(\.layoutDirection, .leftToRight)
                    }
                }

                // 6-digit PIN input boxes (1:1 port of Kotlin `TokenInputRow.kt`: 36×48 pt, 12 pt radius, SpaceBetween)
                if !isTerminal {
                    HStack(spacing: 0) {
                        ForEach(0..<6, id: \.self) { index in
                            let char = index < pinInput.count
                                ? String(pinInput[pinInput.index(pinInput.startIndex, offsetBy: index)])
                                : ""
                            let isActive = pinFieldFocused && index == min(pinInput.count, 5) && !inputLocked
                            let boxShape = RoundedRectangle(
                                cornerRadius: TokenViewMetrics.digitBoxCornerRadius,
                                style: .continuous
                            )
                            ZStack {
                                Text(char)
                                    .font(.system(size: 28, weight: .regular, design: .monospaced))
                                    .foregroundStyle(uiError != nil ? theme.error : theme.primary)
                                if isActive && char.isEmpty && uiError == nil {
                                    PinBoxCaretView(color: theme.primary)
                                }
                            }
                            .frame(
                                width: TokenViewMetrics.digitBoxWidth,
                                height: TokenViewMetrics.digitBoxHeight
                            )
                            .background(theme.surfaceContainerHighest)
                            .clipShape(boxShape)
                            .overlay(
                                boxShape.stroke(
                                    uiError != nil
                                        ? theme.error
                                        : (isActive ? theme.primary : theme.outlineVariant),
                                    lineWidth: isActive || uiError != nil
                                        ? CrossPasteUISize.tiny4X
                                        : CrossPasteUISize.tiny5X
                                )
                            )
                            if index < 5 {
                                Spacer(minLength: 0)
                            }
                        }
                    }
                    // Keep 6-digit PIN boxes ordered strictly left-to-right under RTL locales.
                    .environment(\.layoutDirection, .leftToRight)
                    .opacity(inputLocked ? 0.5 : 1.0)
                    .background(alignment: .topLeading) {
                        TextField("", text: pinBinding)
                            .textFieldStyle(.plain)
                            .focusEffectDisabled()
                            .foregroundStyle(.clear)
                            .tint(.clear)
                            .focused($pinFieldFocused)
                            .frame(width: 1, height: 1)
                            .clipped()
                            .opacity(0.001)
                            .allowsHitTesting(false)
                            .disabled(inputLocked)
                            .onSubmit {
                                if canSubmit { submitPin() }
                            }
                    }
                    .contentShape(Rectangle())
                    .onTapGesture {
                        if !inputLocked {
                            pinFieldFocused = true
                        }
                    }
                }

                // Error / terminal state feedback
                if let uiError {
                    Text(localeStore.t(uiError.copyKey))
                        .font(theme.font(size: 12, weight: .regular))
                        .foregroundStyle(theme.error)
                        .fixedSize(horizontal: false, vertical: true)
                }
                if let state = session?.state, state.isTerminal {
                    Text(localeStore.t(state.copyKey))
                        .font(theme.font(size: 14, weight: .regular))
                        .foregroundStyle(theme.onSurfaceVariant)
                }
            }
            .padding(.top, 20)

            // Actions (M3 AlertDialog `28pt` below body)
            HStack(spacing: CrossPasteUISize.tiny) {
                Spacer()
                CrossPasteDialogButton(
                    title: localeStore.t(isTerminal ? "pairing_v3_dismiss" : "cancel"),
                    type: .text,
                    isEnabled: !isLoading,
                    action: cancelPairing
                )

                if canRetry {
                    CrossPasteDialogButton(
                        title: localeStore.t("retry"),
                        type: .filled,
                        isEnabled: !isLoading,
                        isLoading: isLoading,
                        action: retryPairing
                    )
                } else if showConfirm {
                    CrossPasteDialogButton(
                        title: localeStore.t("confirm"),
                        type: .filled,
                        isEnabled: canSubmit,
                        isLoading: isLoading,
                        action: submitPin
                    )
                }
            }
            .padding(.top, 28)
        }
        .padding(CrossPasteUISize.xLarge)
        .frame(width: 360)
        .background(theme.surfaceContainerHigh)
        .onAppear {
            if session == nil || session?.state.isTerminal == true {
                startPairing()
            }
            if !inputLocked && !isTerminal {
                pinFieldFocused = true
            }
        }
        .onChange(of: inputLocked) { _, locked in
            if !locked && !isTerminal {
                pinFieldFocused = true
            }
        }
        .onChange(of: session?.sessionId) {
            pinInput = ""
            uiError = nil
            recovery = .none
            if !inputLocked && !isTerminal {
                pinFieldFocused = true
            }
        }
        .onChange(of: session?.tokenGeneration) {
            pinInput = ""
            uiError = nil
            recovery = .none
            if !inputLocked && !isTerminal {
                pinFieldFocused = true
            }
        }
        .onChange(of: canAutoSubmit) { _, ready in
            if ready, autoConfirmGate.tryConsume(canAutoConfirm: canAutoSubmit) {
                submitPin()
            }
        }
        .onChange(of: device.appInstanceId) { _, _ in
            autoConfirmGate = TokenAutoConfirmGate()
        }
        .onChange(of: dismissNonce) { _, _ in
            cancelPairing()
        }
        .onDisappear {
            if let active = devicesStore.latestActiveInitiatorSession(for: device.appInstanceId) {
                devicesStore.pairingV3CancelDetached(sessionId: active.sessionId)
            }
        }
    }

    private func startPairing() {
        guard !isLoading else { return }
        isLoading = true
        uiError = nil
        Task {
            let result = await devicesStore.pairingV3Start(peerAppInstanceId: device.appInstanceId)
            applyResult(result)
        }
    }

    private func submitPin() {
        guard let sessionId = session?.sessionId,
              !isLoading,
              PairingTokenCardLogic.isCompleteAsciiPin(pinInput) else { return }
        autoConfirmGate.markConsumed()
        isLoading = true
        uiError = nil
        let submittedPin = pinInput
        Task {
            let result = await devicesStore.pairingV3SubmitPin(sessionId: sessionId, pin: submittedPin)
            if case let .error(reason, rec) = result,
               reason == .incorrectPin,
               rec == .refreshOffer
            {
                // 1:1 with Kotlin `autoRefreshAfterIncorrectPin`: show incorrect PIN for 1s,
                // then refresh the offer and clear input automatically.
                uiError = .incorrectPin
                recovery = .none
                try? await Task.sleep(nanoseconds: 1_000_000_000)
                uiError = nil
                let refreshed = await devicesStore.pairingV3Recover(sessionId: sessionId)
                pinInput = ""
                applyResult(refreshed)
                pinFieldFocused = true
            } else {
                applyResult(result)
            }
        }
    }

    private func retryPairing() {
        guard !isLoading else { return }
        let currentSessionId = session?.sessionId
        switch recovery {
        case .retryStart:
            startPairing()
        case .refreshOffer, .retryCommit:
            guard let currentSessionId else { return }
            isLoading = true
            uiError = nil
            Task {
                let result = await devicesStore.pairingV3Recover(sessionId: currentSessionId)
                applyResult(result)
            }
        case .restart:
            guard let currentSessionId else { return }
            isLoading = true
            pinInput = ""
            uiError = nil
            Task {
                let result = await devicesStore.pairingV3Restart(
                    sessionId: currentSessionId,
                    peerAppInstanceId: device.appInstanceId
                )
                pinInput = ""
                applyResult(result)
                if !inputLocked && !isTerminal {
                    pinFieldFocused = true
                }
            }
        case .none:
            break
        }
    }

    private func cancelPairing() {
        guard !isLoading else { return }
        isLoading = true
        let currentSession = session
        Task {
            defer { isLoading = false }
            if let currentSession {
                if currentSession.state.isTerminal {
                    _ = await devicesStore.pairingV3Dismiss(sessionId: currentSession.sessionId)
                } else {
                    _ = await devicesStore.pairingV3Cancel(sessionId: currentSession.sessionId)
                }
            }
            devicesStore.ignoreVerifyDevice(appInstanceId: device.appInstanceId)
        }
    }

    private func applyResult(_ result: PairingV3UiResult) {
        isLoading = false
        switch result {
        case .sessionReady, .paired:
            uiError = nil
            recovery = .none
        case let .error(reason, rec):
            uiError = reason
            recovery = rec
        }
    }
}

private struct PinBoxCaretView: View {
    let color: Color
    @State private var visible = true

    var body: some View {
        RoundedRectangle(cornerRadius: 1, style: .continuous)
            .fill(color)
            .frame(width: 1.5, height: 28)
            .opacity(visible ? 1 : 0)
            .task {
                visible = true
                while !Task.isCancelled {
                    try? await Task.sleep(nanoseconds: 530_000_000)
                    guard !Task.isCancelled else { break }
                    visible.toggle()
                }
            }
    }
}
