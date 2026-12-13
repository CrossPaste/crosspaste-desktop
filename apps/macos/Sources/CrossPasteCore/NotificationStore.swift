import AppKit
import CrossPasteFFI
import Foundation
import SwiftUI
import UserNotifications

/// Plays native macOS system sounds matching Kotlin `DesktopSoundService.kt`:
/// - `Basso` on error notifications
/// - `Blow` on success notifications
/// - `Glass` / `Pop` when enabling/disabling clipboard listening
public enum CrossPasteSoundPlayer {
    public static func play(for messageType: NotificationMessageType) {
        switch messageType {
        case .error:
            NSSound(named: NSSound.Name("Basso"))?.play()
        case .success:
            NSSound(named: NSSound.Name("Blow"))?.play()
        case .info, .warning:
            break
        }
    }
}

/// Posts macOS Notification Center alerts when the app is running inside a bundled `.app`
/// (matching Kotlin `DesktopNotificationManager.postMacosNotification`). Safely returns `false`
/// under `swift test` or unbundled binaries so callers fall back to in-app toasts without crashing.
public enum MacOSUserNotifier {
    public static var isBundledApp: Bool {
        Bundle.main.bundleURL.pathExtension.caseInsensitiveCompare("app") == .orderedSame
            && Bundle.main.bundleIdentifier != nil
    }

    public static func post(
        _ notification: UiNotification,
        completion: @escaping @Sendable (Bool) -> Void
    ) {
        guard isBundledApp else {
            completion(false)
            return
        }
        let center = UNUserNotificationCenter.current()
        let title = notification.title
        let body = notification.message ?? ""
        let identifier = "crosspaste-\(notification.id)-\(UUID().uuidString)"
        center.getNotificationSettings { settings in
            let deliver = {
                let content = UNMutableNotificationContent()
                content.title = title
                if !body.isEmpty {
                    content.body = body
                }
                let request = UNNotificationRequest(
                    identifier: identifier,
                    content: content,
                    trigger: nil
                )
                center.add(request) { error in
                    completion(error == nil)
                }
            }
            switch settings.authorizationStatus {
            case .authorized, .provisional:
                deliver()
            case .notDetermined:
                center.requestAuthorization(options: [.alert]) { granted, error in
                    if granted && error == nil {
                        deliver()
                    } else {
                        completion(false)
                    }
                }
            default:
                completion(false)
            }
        }
    }
}

/// Shared observable notification store backed by Rust's `NotificationService` and
/// persistent `NotificationCenterService`.
@MainActor
public final class NotificationStore: ObservableObject {
    @Published public private(set) var activeToasts: [UiNotification] = []
    @Published public private(set) var savedNotifications: [SavedNotificationViewModel] = []
    @Published public private(set) var isNotificationCenterLoaded: Bool = false
    @Published public private(set) var isLoadingSavedNotifications: Bool = false
    @Published public private(set) var notificationCenterLoadFailed: Bool = false
    @Published public private(set) var isClearingSavedNotifications: Bool = false
    @Published public private(set) var notificationCenterClearFailed: Bool = false
    @Published public var hasSavedNotifications: Bool = false

    /// Whether sound effects are currently enabled (wired to `SettingsStore.snapshot.enableSoundEffect`).
    public var isSoundEnabled: () -> Bool = { false }
    /// Whether an in-app toast host (Main Window or Search Window) is currently visible on screen.
    public var isInAppOverlayVisible: () -> Bool = { true }
    /// Sound playback hook (overridable in unit tests).
    public var soundPlayer: (NotificationMessageType) -> Void = CrossPasteSoundPlayer.play(for:)
    /// Async OS notification delivery hook (overridable in unit tests). Invokes `completion(true)`
    /// only after macOS accepts the notification request; `completion(false)` triggers in-app toast
    /// fallback.
    public var systemNotifier: (UiNotification, @escaping @Sendable (Bool) -> Void) -> Void =
        MacOSUserNotifier.post

    private var host: AppHostProtocol?
    private var subscription: NotificationSubscriptionHandle?
    private var listenerBridge: NotificationListenerBridge?
    private var centerSubscription: NotificationCenterSubscriptionHandle?
    private var centerListenerBridge: NotificationCenterListenerBridge?
    private var expiryTasks: [UInt64: Task<Void, Never>] = [:]
    private var localIdSeed: UInt64 = 1_000_000
    private var appliedCenterRevision: UInt64 = 0
    private let centerQueue = DispatchQueue(
        label: "com.crosspaste.macos.notification-center",
        qos: .userInitiated
    )

    public init() {}

    public func attach(host: AppHostProtocol) {
        detach()
        self.host = host
        self.appliedCenterRevision = 0

        let bridge = NotificationListenerBridge { [weak self] notification in
            self?.enqueue(notification)
        }
        self.listenerBridge = bridge
        do {
            self.subscription = try host.subscribeNotifications(listener: bridge)
        } catch {
            // Keep store operational for local fallback notices even if host subscription fails.
        }

        let centerBridge = NotificationCenterListenerBridge { [weak self] snapshot in
            self?.applyCenterSnapshot(snapshot)
        }
        self.centerListenerBridge = centerBridge
        do {
            self.centerSubscription = try host.subscribeSavedNotifications(listener: centerBridge)
        } catch {
            // Keep operational if subscription fails.
        }

        loadSavedNotifications()
    }

    public func detach() {
        listenerBridge?.invalidate()
        listenerBridge = nil
        subscription?.cancel()
        subscription = nil
        centerListenerBridge?.invalidate()
        centerListenerBridge = nil
        centerSubscription?.cancel()
        centerSubscription = nil
        host = nil
        appliedCenterRevision = 0
        for task in expiryTasks.values {
            task.cancel()
        }
        expiryTasks.removeAll()
    }

    public func loadSavedNotifications() {
        guard let host else {
            isNotificationCenterLoaded = true
            isLoadingSavedNotifications = false
            return
        }
        isLoadingSavedNotifications = true
        notificationCenterLoadFailed = false
        centerQueue.async { [weak self] in
            do {
                let snapshot = try host.loadSavedNotifications()
                Task { @MainActor [weak self] in
                    guard let self else { return }
                    self.isLoadingSavedNotifications = false
                    self.notificationCenterLoadFailed = false
                    self.applyCenterSnapshot(snapshot)
                }
            } catch {
                Task { @MainActor [weak self] in
                    guard let self else { return }
                    self.isLoadingSavedNotifications = false
                    self.notificationCenterLoadFailed = true
                }
            }
        }
    }

    public func clearSavedNotifications() {
        guard let host else {
            savedNotifications = []
            hasSavedNotifications = false
            return
        }
        guard !isClearingSavedNotifications else { return }
        isClearingSavedNotifications = true
        notificationCenterClearFailed = false
        centerQueue.async { [weak self] in
            do {
                let snapshot = try host.clearSavedNotifications()
                Task { @MainActor [weak self] in
                    guard let self else { return }
                    self.isClearingSavedNotifications = false
                    self.notificationCenterClearFailed = false
                    self.applyCenterSnapshot(snapshot)
                }
            } catch {
                Task { @MainActor [weak self] in
                    guard let self else { return }
                    self.isClearingSavedNotifications = false
                    self.notificationCenterClearFailed = true
                }
            }
        }
    }

    public func refreshSavedNotificationsLocalizationAndTimes() {
        guard let host else { return }
        let snapshot = host.currentSavedNotifications()
        if snapshot.loaded {
            savedNotifications = snapshot.entries
            hasSavedNotifications = snapshot.hasSavedNotifications
            isNotificationCenterLoaded = true
        }
    }

    public func saveNotification(
        titleKey: String,
        messageKey: String? = nil,
        messageType: NotificationMessageType = .info,
        onceKey: String? = nil,
        messageArgs: [String] = []
    ) {
        guard let host else { return }
        centerQueue.async {
            _ = try? host.saveNotification(
                titleKey: titleKey,
                messageKey: messageKey,
                messageType: messageType,
                onceKey: onceKey,
                messageArgs: messageArgs
            )
        }
    }

    /// Test / preview helper to inject saved notifications without a live host.
    public func setSavedNotificationsForTesting(_ entries: [SavedNotificationViewModel]) {
        savedNotifications = entries
        hasSavedNotifications = !entries.isEmpty
        isNotificationCenterLoaded = true
        notificationCenterLoadFailed = false
    }

    private func applyCenterSnapshot(_ snapshot: NotificationCenterSnapshot) {
        guard snapshot.loaded else { return }
        if snapshot.revision < appliedCenterRevision {
            return
        }
        appliedCenterRevision = snapshot.revision
        savedNotifications = snapshot.entries
        hasSavedNotifications = snapshot.hasSavedNotifications
        isNotificationCenterLoaded = true
        notificationCenterLoadFailed = false
    }

    public func enqueue(_ notification: UiNotification) {
        if isSoundEnabled() {
            soundPlayer(notification.messageType)
        }
        let needsSystemAlert =
            notification.messageType == .error || notification.messageType == .warning
        if needsSystemAlert && !isInAppOverlayVisible() {
            systemNotifier(notification) { [weak self] delivered in
                guard !delivered else { return }
                Task { @MainActor [weak self] in
                    self?.enqueueInAppToast(notification)
                }
            }
            return
        }
        enqueueInAppToast(notification)
    }

    private func enqueueInAppToast(_ notification: UiNotification) {
        withAnimation(.easeInOut(duration: 0.2)) {
            activeToasts.insert(notification, at: 0)
            if activeToasts.count > 5 {
                activeToasts.removeLast(activeToasts.count - 5)
            }
        }
        if let durationMs = notification.durationMs, durationMs > 0 {
            let id = notification.id
            expiryTasks[id]?.cancel()
            expiryTasks[id] = Task { @MainActor [weak self] in
                try? await Task.sleep(nanoseconds: durationMs * 1_000_000)
                guard !Task.isCancelled else { return }
                self?.dismiss(id: id)
            }
        }
    }

    public func pushLocal(
        title: String,
        message: String? = nil,
        messageType: NotificationMessageType = .info,
        durationMs: UInt64? = 3_000
    ) {
        localIdSeed += 1
        enqueue(
            UiNotification(
                id: localIdSeed,
                title: title,
                message: message,
                messageType: messageType,
                durationMs: durationMs
            )
        )
    }

    public func dismiss(id: UInt64) {
        expiryTasks[id]?.cancel()
        expiryTasks.removeValue(forKey: id)
        withAnimation(.easeInOut(duration: 0.2)) {
            activeToasts.removeAll { $0.id == id }
        }
    }
}

/// Lightweight overlay rendering live `NotificationStore` toasts (mirrors Kotlin `NotificationHost.kt`).
public struct NotificationToastOverlay: View {
    @ObservedObject public var notificationStore: NotificationStore
    public let topPadding: CGFloat
    @Environment(\.crossPasteTheme) private var theme

    public init(notificationStore: NotificationStore, topPadding: CGFloat = 36) {
        self.notificationStore = notificationStore
        self.topPadding = topPadding
    }

    public var body: some View {
        VStack(spacing: CrossPasteUISize.tiny) {
            ForEach(notificationStore.activeToasts, id: \.id) { toast in
                toastCard(toast)
                    .transition(.move(edge: .top).combined(with: .opacity))
            }
        }
        // Default 36pt offsets below the 28pt macOS fullSizeContentView titlebar drag strip;
        // borderless overlays like Search Window pass a smaller top inset.
        .padding(.top, topPadding)
        .padding(.horizontal, CrossPasteUISize.medium)
        .frame(maxWidth: 380)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
        .allowsHitTesting(!notificationStore.activeToasts.isEmpty)
    }

    private func toastCard(_ toast: UiNotification) -> some View {
        let style = styleFor(toast.messageType)
        let hasMessage = toast.message.map { !$0.isEmpty } ?? false
        return HStack(alignment: hasMessage ? .top : .center, spacing: CrossPasteUISize.small2X) {
            CrossPasteIconView(style.icon, size: 18)
                .foregroundStyle(style.iconColor)
                .padding(.top, hasMessage ? 2 : 0)

            VStack(alignment: .leading, spacing: 3) {
                Text(toast.title)
                    .font(theme.font(size: 13, weight: .semibold))
                    .foregroundStyle(theme.onSurface)
                    .fixedSize(horizontal: false, vertical: true)
                if let message = toast.message, !message.isEmpty {
                    Text(message)
                        .font(theme.font(size: 12, weight: .regular))
                        .foregroundStyle(theme.onSurfaceVariant)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            .padding(.top, hasMessage ? 1 : 0)

            Spacer(minLength: 4)

            ToastCloseButton {
                notificationStore.dismiss(id: toast.id)
            }
            .padding(.top, hasMessage ? -4 : 0)
            .padding(.vertical, hasMessage ? 0 : -2)
            .padding(.trailing, -4)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
        .background(theme.sectionCardBackground)
        .clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 12, style: .continuous)
                .stroke(style.borderColor, lineWidth: 1)
        )
        .shadow(color: Color.black.opacity(theme.isDark ? 0.45 : 0.12), radius: 10, x: 0, y: 4)
    }

    private func styleFor(_ type: NotificationMessageType) -> (icon: CrossPasteIcon, iconColor: Color, borderColor: Color) {
        switch type {
        case .info:
            return (.infoFilled, theme.infoColor, theme.outlineVariant)
        case .success:
            return (.checkCircleFilled, theme.successColor, theme.successContainer)
        case .warning:
            return (.warningFilled, theme.warningColor, theme.warningContainer)
        case .error:
            return (.errorFilled, theme.error, theme.errorContainer)
        }
    }
}

private struct ToastCloseButton: View {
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
        .onHover { hovering in
            withAnimation(.easeInOut(duration: 0.12)) {
                isHovered = hovering
            }
        }
    }
}
