import CrossPasteFFI
import Foundation
import SwiftUI

/// Modal dialogs presented over the Main Window for device actions (1:1 with Kotlin dialogs).
public enum DevicesDialog: Equatable {
    case currentDevice
    case addDevice
    case editNote(DeviceUiModel)
    case removeDevice(DeviceUiModel)
}

/// Thin Swift adapter over `crosspaste_ui_core::devices` pairing token card logic.
public enum PairingTokenCardLogic {
    /// Default PIN lifetime in seconds (Kotlin `PairingV3.DEFAULT_PIN_LIFETIME = 30.seconds`).
    public static let defaultPinLifetimeSeconds: Double = 30.0

    /// Default acceptance window renewal interval in seconds
    /// (Kotlin `PairingAcceptanceWindow.DEFAULT_WINDOW_DURATION / 2 = 2.5 minutes`).
    public static let acceptanceWindowRenewIntervalSeconds: UInt64 = 150

    public static func acceptorSessions(
        from sessions: [PairingSessionViewModel]
    ) -> [PairingSessionViewModel] {
        CrossPasteFFI.acceptorPairingSessions(sessions: sessions)
    }

    /// `TRUSTED` (connected) and `CANCELLED` (peer abandoned the handshake) auto-close their own card.
    public static func isSelfDismissing(_ state: PairingSessionState) -> Bool {
        CrossPasteFFI.isPairingSessionSelfDismissing(state: state)
    }

    /// Sessions that need a visible token card on the acceptor side.
    /// Self-dismissing states auto-close; `REJECTED` is hidden without being dismissed so the
    /// initiator's next request still receives `PAIRING_REJECTED`.
    public static func visibleTokenCardSessions(
        from sessions: [PairingSessionViewModel]
    ) -> [PairingSessionViewModel] {
        CrossPasteFFI.visibleTokenCardSessions(sessions: sessions)
    }

    public static func selfDismissingSessionIds(
        from sessions: [PairingSessionViewModel]
    ) -> [String] {
        CrossPasteFFI.selfDismissingSessionIds(sessions: sessions)
    }

    /// Rounded-up whole seconds remaining before `expiresAt` (epoch millis), clamped at `0`.
    public static func secondsUntil(expiresAt: Int64, nowEpochMillis: Int64) -> Int64 {
        CrossPasteFFI.pairingSecondsUntil(expiresAtMs: expiresAt, nowEpochMs: nowEpochMillis)
    }

    /// Draining progress bar fraction in `[0, 1]`.
    public static func pinProgress(
        secondsRemaining: Int64,
        lifetimeSeconds: Double = defaultPinLifetimeSeconds
    ) -> Double {
        CrossPasteFFI.pairingPinProgress(
            secondsRemaining: secondsRemaining,
            lifetimeSeconds: lifetimeSeconds
        )
    }

    /// Strips non-ASCII-digit characters and caps the PIN to 6 digits via `crosspaste-ui-core`.
    public static func sanitizePinInput(_ raw: String) -> String {
        CrossPasteFFI.sanitizePinInput(raw: raw)
    }

    /// Returns `true` only when `pin` consists of exactly 6 ASCII digits (`0`–`9`).
    public static func isCompleteAsciiPin(_ pin: String) -> Bool {
        pin.utf8.count == 6 && pin.utf8.allSatisfy { (UInt8(ascii: "0")...UInt8(ascii: "9")).contains($0) }
    }
}

/// One-shot gate for auto-confirming a verification dialog the first time all 6 digits are
/// entered. Once consumed (by auto-confirm or a complete manual submission), retries after
/// failure, digit edits, PIN refreshes, or session restarts require manually clicking Confirm
/// (Kotlin `#5382`).
public struct TokenAutoConfirmGate: Equatable, Sendable {
    public private(set) var consumed: Bool = false

    public init() {}

    public mutating func tryConsume(canAutoConfirm: Bool) -> Bool {
        guard canAutoConfirm, !consumed else { return false }
        consumed = true
        return true
    }

    public mutating func markConsumed() {
        consumed = true
    }
}

/// Shared observable devices & Pairing v3 store backed by Rust `AppHost`.
@MainActor
public final class DevicesStore: ObservableObject {
    @Published public private(set) var snapshot: DevicesSnapshot
    @Published public private(set) var isAttached: Bool = false
    @Published public var activeDialog: DevicesDialog?

    /// Invoked when a remote device requests `/sync/showPairingCode` or starts a new incoming
    /// acceptor pairing session so the host app can bring the Main Window forward (mirrors
    /// Kotlin `DesktopAppTokenService.preShowPairingCode`).
    public var onRequestShowMainWindow: (() -> Void)?

    private var host: AppHostProtocol?
    private let subscription = ManagedSubscription<DevicesSubscriptionHandle> { $0.cancel() }
    private var appliedRevision: UInt64 = 0
    private var lastShowPairingCodeSeq: UInt64 = 0
    private var hasObservedInitialSnapshot = false
    private var knownVisibleAcceptorSessionIds: Set<String> = []
    private var dismissingSessionIds: Set<String> = []
    /// Desired local acceptance state driven by visible UI (`PairingCodePageView` + Main Window).
    /// Preserved across `detach()` / `attach(host:)` so a page opened during startup activates as
    /// soon as the host finishes attaching.
    private var desiredLocalPairingAcceptanceActive = false
    /// Whether the currently attached `host` has an active local acceptance open + renewal loop.
    private var appliedLocalPairingAcceptanceActive = false
    private var localPairingRenewTask: Task<Void, Never>?
    private var acceptanceWindowQueueTask: Task<Void, Never>?
    /// Desired Pairing Code QR token refresh state driven by visible `PairingCodePageView`.
    /// Preserved across `detach()` / `attach(host:)` just like local acceptance state.
    private var desiredPairingQrActive = false
    /// Whether the currently attached `host` has active QR token rotation started.
    private var appliedPairingQrActive = false
    private var qrCommandQueueTask: Task<Void, Never>?
    /// Per-device FIFO mutation queues so rapid toggle/rename actions on the same device
    /// cannot race out of order on background threads.
    private var deviceMutationQueueById: [String: Task<Void, Never>] = [:]

    public init(initialSnapshot: DevicesSnapshot = DevicesStore.defaultSnapshot()) {
        self.snapshot = initialSnapshot
        self.lastShowPairingCodeSeq = initialSnapshot.showPairingCodeSeq
    }

    public nonisolated static func defaultSnapshot() -> DevicesSnapshot {
        let osVersion = ProcessInfo.processInfo.operatingSystemVersion
        let versionStr = "\(osVersion.majorVersion).\(osVersion.minorVersion).\(osVersion.patchVersion)"
        return DevicesSnapshot(
            revision: 0,
            localDevice: LocalDeviceViewModel(
                appInstanceId: "",
                deviceName: Host.current().localizedName ?? "Mac",
                userName: NSUserName(),
                appVersion: Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String ?? "3.0.1",
                deviceId: "",
                platformKind: .macos,
                platformDisplayName: "macOS",
                platformVersion: versionStr,
                arch: "aarch64",
                port: 0,
                cloudEntitled: false,
                cloudLinkState: .disconnected,
                cloudAllowSend: true,
                cloudAllowReceive: true
            ),
            onlineDevices: [],
            offlineDevices: [],
            nearbyDevices: [],
            blockedDevices: [],
            searchingNearby: false,
            unverifiedDevice: nil,
            pairingSessions: [],
            acceptanceOpenUntil: 0,
            acceptanceLocked: false,
            showPairingCodeSeq: 0,
            qrCodePayload: nil,
            qrCodeExpiresAt: 0
        )
    }

    public func attach(host: AppHostProtocol) {
        detach()
        self.host = host
        self.isAttached = true
        self.appliedRevision = 0
        self.hasObservedInitialSnapshot = false
        self.knownVisibleAcceptorSessionIds = []
        self.dismissingSessionIds = []

        if let initial = try? host.currentDevices() {
            applySnapshot(initial)
        }

        let bridge = DevicesListenerBridge { [weak self] next in
            self?.applySnapshot(next)
        }
        do {
            try subscription.attach(bridge: bridge) {
                try host.subscribeDevices(listener: bridge)
            }
        } catch {
            // Keep current snapshot if live subscription fails.
        }

        syncLocalPairingAcceptanceWithHost()
        syncPairingQrWithHost()
    }

    public func detach() {
        subscription.detach()
        localPairingRenewTask?.cancel()
        localPairingRenewTask = nil
        appliedLocalPairingAcceptanceActive = false
        acceptanceWindowQueueTask = nil
        appliedPairingQrActive = false
        qrCommandQueueTask = nil
        deviceMutationQueueById.removeAll()
        host = nil
        isAttached = false
        hasObservedInitialSnapshot = false
        knownVisibleAcceptorSessionIds = []
        dismissingSessionIds = []
    }

    private func applySnapshot(_ next: DevicesSnapshot) {
        guard next.revision >= appliedRevision else { return }
        appliedRevision = next.revision
        snapshot = next

        let visibleAcceptorIds = Set(
            PairingTokenCardLogic.visibleTokenCardSessions(from: next.pairingSessions).map(\.sessionId)
        )
        let currentSessionIds = Set(next.pairingSessions.map(\.sessionId))
        dismissingSessionIds.formIntersection(currentSessionIds)

        var shouldBringMainWindowForward = false
        if !hasObservedInitialSnapshot {
            hasObservedInitialSnapshot = true
            lastShowPairingCodeSeq = next.showPairingCodeSeq
            if !visibleAcceptorIds.isEmpty {
                shouldBringMainWindowForward = true
            }
        } else {
            if next.showPairingCodeSeq != lastShowPairingCodeSeq {
                lastShowPairingCodeSeq = next.showPairingCodeSeq
                shouldBringMainWindowForward = true
            }
            if !visibleAcceptorIds.subtracting(knownVisibleAcceptorSessionIds).isEmpty {
                shouldBringMainWindowForward = true
            }
        }
        knownVisibleAcceptorSessionIds = visibleAcceptorIds

        if shouldBringMainWindowForward {
            onRequestShowMainWindow?()
        }

        // Mirrors Kotlin `PairingV3SelfDismissEffect`: auto-dismiss `TRUSTED` and `CANCELLED`
        // acceptor sessions even when the main window or token popup is not mounted.
        let toDismiss = PairingTokenCardLogic.selfDismissingSessionIds(from: next.pairingSessions)
            .filter { !dismissingSessionIds.contains($0) }
        if !toDismiss.isEmpty, let activeHost = host {
            for sessionId in toDismiss {
                dismissingSessionIds.insert(sessionId)
                Task.detached(priority: .utility) {
                    _ = try? activeHost.pairingV3Dismiss(sessionId: sessionId)
                }
            }
        }
    }

    public func pairedDevice(for appInstanceId: String) -> DeviceUiModel? {
        if let online = snapshot.onlineDevices.first(where: { $0.appInstanceId == appInstanceId }) {
            return online
        }
        return snapshot.offlineDevices.first(where: { $0.appInstanceId == appInstanceId })
    }

    public func nearbyDevice(for appInstanceId: String) -> NearbyDeviceViewModel? {
        snapshot.nearbyDevices.first(where: { $0.appInstanceId == appInstanceId })
    }

    public func latestInitiatorSession(for appInstanceId: String) -> PairingSessionViewModel? {
        CrossPasteFFI.latestInitiatorSession(
            sessions: snapshot.pairingSessions,
            peerAppInstanceId: appInstanceId
        )
    }

    public func latestActiveInitiatorSession(for appInstanceId: String) -> PairingSessionViewModel? {
        CrossPasteFFI.latestActiveInitiatorSession(
            sessions: snapshot.pairingSessions,
            peerAppInstanceId: appInstanceId
        )
    }

    // MARK: - Device Actions

    public func refreshAllDevices() {
        guard let host else { return }
        Task.detached(priority: .userInitiated) {
            try? host.refreshAllDevices()
        }
    }

    public func refreshDevice(appInstanceId: String) async {
        guard let host else { return }
        await Task.detached(priority: .userInitiated) {
            try? host.refreshDevice(appInstanceId: appInstanceId)
        }.value
    }

    public func refreshNearbyDevices() {
        guard let host else { return }
        Task.detached(priority: .userInitiated) {
            try? host.refreshNearbyDevices()
        }
    }

    public func pairNearbyDevice(appInstanceId: String) {
        guard let host else { return }
        Task.detached(priority: .userInitiated) {
            try? host.pairNearbyDevice(appInstanceId: appInstanceId)
        }
    }

    public func blockNearbyDevice(appInstanceId: String) {
        guard let host else { return }
        Task.detached(priority: .userInitiated) {
            try? host.blockNearbyDevice(appInstanceId: appInstanceId)
        }
    }

    public func unblockDevice(appInstanceId: String) {
        guard let host else { return }
        Task.detached(priority: .userInitiated) {
            _ = try? host.unblockDevice(appInstanceId: appInstanceId)
        }
    }

    public func addDeviceManually(ip: String, port: UInt16) async -> AddDeviceOutcome? {
        guard let host else { return nil }
        return await Task.detached(priority: .userInitiated) {
            try? host.addDeviceManually(ip: ip, port: port)
        }.value
    }

    private func enqueueDeviceMutation(
        for appInstanceId: String,
        _ operation: @escaping @Sendable (AppHostProtocol) -> Void
    ) {
        guard let activeHost = host else { return }
        let previous = deviceMutationQueueById[appInstanceId]
        let nextTask = Task.detached(priority: .userInitiated) {
            await previous?.value
            operation(activeHost)
        }
        deviceMutationQueueById[appInstanceId] = nextTask
        Task { @MainActor [weak self] in
            await nextTask.value
            if self?.deviceMutationQueueById[appInstanceId] == nextTask {
                self?.deviceMutationQueueById.removeValue(forKey: appInstanceId)
            }
        }
    }

    public func updateNoteName(appInstanceId: String, noteName: String) {
        enqueueDeviceMutation(for: appInstanceId) { host in
            try? host.updateDeviceNoteName(appInstanceId: appInstanceId, noteName: noteName)
        }
    }

    public func updateAllowSend(appInstanceId: String, allowSend: Bool) {
        enqueueDeviceMutation(for: appInstanceId) { host in
            try? host.updateDeviceAllowSend(appInstanceId: appInstanceId, allowSend: allowSend)
        }
    }

    public func updateAllowReceive(appInstanceId: String, allowReceive: Bool) {
        enqueueDeviceMutation(for: appInstanceId) { host in
            try? host.updateDeviceAllowReceive(appInstanceId: appInstanceId, allowReceive: allowReceive)
        }
    }

    public func removeDevice(appInstanceId: String) {
        guard let host else { return }
        Task.detached(priority: .userInitiated) {
            try? host.removeDevice(appInstanceId: appInstanceId)
        }
    }

    public func toVerifyDevice(appInstanceId: String) {
        guard let host else { return }
        Task.detached(priority: .userInitiated) {
            try? host.toVerifyDevice(appInstanceId: appInstanceId)
        }
    }

    public func ignoreVerifyDevice(appInstanceId: String) {
        guard let host else { return }
        Task.detached(priority: .userInitiated) {
            try? host.ignoreVerifyDevice(appInstanceId: appInstanceId)
        }
    }

    // MARK: - Pairing v3 Actions

    public func pairingV3Start(peerAppInstanceId: String) async -> PairingV3UiResult {
        guard let host else {
            return .error(reason: .failed, recovery: .none)
        }
        return await Task.detached(priority: .userInitiated) {
            (try? host.pairingV3Start(peerAppInstanceId: peerAppInstanceId))
                ?? .error(reason: .failed, recovery: .none)
        }.value
    }

    public func pairingV3SubmitPin(sessionId: String, pin: String) async -> PairingV3UiResult {
        guard let host else {
            return .error(reason: .failed, recovery: .none)
        }
        return await Task.detached(priority: .userInitiated) {
            (try? host.pairingV3SubmitPin(sessionId: sessionId, pin: pin))
                ?? .error(reason: .failed, recovery: .none)
        }.value
    }

    public func pairingV3Recover(sessionId: String) async -> PairingV3UiResult {
        guard let host else {
            return .error(reason: .failed, recovery: .none)
        }
        return await Task.detached(priority: .userInitiated) {
            (try? host.pairingV3Recover(sessionId: sessionId))
                ?? .error(reason: .failed, recovery: .none)
        }.value
    }

    public func pairingV3Restart(sessionId: String, peerAppInstanceId: String) async -> PairingV3UiResult {
        guard let host else {
            return .error(reason: .failed, recovery: .none)
        }
        return await Task.detached(priority: .userInitiated) {
            (try? host.pairingV3Restart(sessionId: sessionId, peerAppInstanceId: peerAppInstanceId))
                ?? .error(reason: .failed, recovery: .none)
        }.value
    }

    public func pairingV3Cancel(sessionId: String) async -> Bool {
        guard let host else { return false }
        return await Task.detached(priority: .userInitiated) {
            (try? host.pairingV3Cancel(sessionId: sessionId)) ?? false
        }.value
    }

    public func pairingV3CancelDetached(sessionId: String) {
        guard let host else { return }
        Task.detached(priority: .utility) {
            _ = try? host.pairingV3Cancel(sessionId: sessionId)
        }
    }

    public func pairingV3Reject(sessionId: String) async -> Bool {
        guard let host else { return false }
        return await Task.detached(priority: .userInitiated) {
            (try? host.pairingV3Reject(sessionId: sessionId)) ?? false
        }.value
    }

    public func pairingV3Dismiss(sessionId: String) async -> Bool {
        guard let host else { return false }
        return await Task.detached(priority: .userInitiated) {
            (try? host.pairingV3Dismiss(sessionId: sessionId)) ?? false
        }.value
    }

    /// Idempotently activates or deactivates the local Pairing v3 acceptance window and its
    /// periodic renewal loop. All host calls (`open`, `renew`, `close`) are serialized in FIFO
    /// submission order so a delayed `close` from a previous visit can never overwrite a newer
    /// `open`. If called before `attach(host:)`, the desired state is retained and applied as soon
    /// as the host attaches.
    public func setLocalPairingAcceptanceActive(_ active: Bool) {
        desiredLocalPairingAcceptanceActive = active
        syncLocalPairingAcceptanceWithHost()
    }

    private func syncLocalPairingAcceptanceWithHost() {
        guard host != nil else {
            localPairingRenewTask?.cancel()
            localPairingRenewTask = nil
            appliedLocalPairingAcceptanceActive = false
            return
        }
        let target = desiredLocalPairingAcceptanceActive
        guard target != appliedLocalPairingAcceptanceActive else { return }
        appliedLocalPairingAcceptanceActive = target
        localPairingRenewTask?.cancel()
        localPairingRenewTask = nil

        if target {
            openPairingAcceptanceWindow()
            let intervalNanos = PairingTokenCardLogic.acceptanceWindowRenewIntervalSeconds * 1_000_000_000
            localPairingRenewTask = Task { @MainActor [weak self] in
                while !Task.isCancelled {
                    try? await Task.sleep(nanoseconds: intervalNanos)
                    guard !Task.isCancelled, let self, self.appliedLocalPairingAcceptanceActive else { break }
                    self.renewPairingAcceptanceWindow()
                }
            }
        } else {
            closePairingAcceptanceWindow()
        }
    }

    public func openPairingAcceptanceWindow() {
        enqueueAcceptanceWindowCommand { host in
            try? host.pairingV3OpenAcceptanceWindow()
        }
    }

    public func renewPairingAcceptanceWindow() {
        enqueueAcceptanceWindowCommand { host in
            try? host.pairingV3RenewAcceptanceWindow()
        }
    }

    public func closePairingAcceptanceWindow() {
        enqueueAcceptanceWindowCommand { host in
            try? host.pairingV3CloseAcceptanceWindow()
        }
    }

    private func enqueueAcceptanceWindowCommand(
        _ operation: @escaping @Sendable (AppHostProtocol) -> Void
    ) {
        guard let activeHost = host else { return }
        let previous = acceptanceWindowQueueTask
        acceptanceWindowQueueTask = Task.detached(priority: .userInitiated) {
            await previous?.value
            operation(activeHost)
        }
    }

    /// Idempotently starts or stops the Pairing Code screen's 30-second QR bearer token rotation
    /// (mirrors Kotlin `AppTokenApi.startRefresh(showToken = false)` / `stopRefresh(hideToken = false)`).
    /// Serialized in FIFO order and preserved across late `attach(host:)`.
    public func setPairingQrActive(_ active: Bool) {
        desiredPairingQrActive = active
        syncPairingQrWithHost()
    }

    private func syncPairingQrWithHost() {
        guard host != nil else {
            appliedPairingQrActive = false
            return
        }
        let target = desiredPairingQrActive
        guard target != appliedPairingQrActive else { return }
        appliedPairingQrActive = target
        if target {
            enqueueQrCommand { host in
                try? host.pairingQrStart()
            }
        } else {
            enqueueQrCommand { host in
                try? host.pairingQrStop()
            }
        }
    }

    private func enqueueQrCommand(
        _ operation: @escaping @Sendable (AppHostProtocol) -> Void
    ) {
        guard let activeHost = host else { return }
        let previous = qrCommandQueueTask
        qrCommandQueueTask = Task.detached(priority: .userInitiated) {
            await previous?.value
            operation(activeHost)
        }
    }
}

public extension PairingSessionState {
    var isTerminal: Bool {
        switch self {
        case .trusted, .rejected, .cancelled, .expired, .failed:
            return true
        case .intentReceived, .pinAvailable, .pakeNegotiating, .peerConfirmed, .committing:
            return false
        }
    }

    var copyKey: String {
        switch self {
        case .intentReceived, .pinAvailable:
            return "pairing_v3_waiting"
        case .pakeNegotiating:
            return "pairing_v3_negotiating"
        case .peerConfirmed, .committing:
            return "pairing_v3_confirming"
        case .trusted:
            return "pairing_v3_trusted"
        case .rejected:
            return "pairing_v3_rejected"
        case .cancelled:
            return "pairing_v3_cancelled"
        case .expired:
            return "pairing_v3_session_expired"
        case .failed:
            return "pairing_v3_failed"
        }
    }
}

public extension PairingV3UiError {
    var copyKey: String {
        switch self {
        case .pinExpired: return "pairing_v3_pin_expired"
        case .incorrectPin: return "pairing_v3_incorrect_pin"
        case .networkFailure: return "pairing_v3_network_failure"
        case .notAccepting: return "pairing_v3_not_accepting"
        case .rejected: return "pairing_v3_rejected"
        case .cancelled: return "pairing_v3_cancelled"
        case .sessionExpired: return "pairing_v3_session_expired"
        case .rateLimited: return "pairing_v3_rate_limited"
        case .capacityExceeded: return "pairing_v3_capacity_exceeded"
        case .unsupported: return "pairing_v3_unsupported"
        case .identityInvalid: return "pairing_v3_identity_invalid"
        case .failed: return "pairing_v3_failed"
        }
    }
}

public extension DevicePlatformKind {
    var icon: CrossPasteIcon {
        switch self {
        case .windows: return .deviceWindows
        case .macos: return .deviceMacos
        case .linux: return .deviceLinux
        case .iphone: return .deviceIphone
        case .iphoneDuo: return .deviceIphoneDuo
        case .ipad: return .deviceIpad
        case .android: return .deviceAndroid
        case .harmony: return .deviceHarmony
        case .chromeExtension: return .chromeExtension
        case .unknown: return .devices
        }
    }
}
