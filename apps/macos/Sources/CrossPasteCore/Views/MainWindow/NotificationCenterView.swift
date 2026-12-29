import CrossPasteFFI
import SwiftUI

/// 1:1 macOS implementation of Kotlin `NotificationCenterContentView.kt`.
public struct NotificationCenterView: View {
    @ObservedObject public var localeStore: LocaleStore
    @ObservedObject public var notificationStore: NotificationStore

    @Environment(\.crossPasteTheme) private var theme
    @State private var refreshTask: Task<Void, Never>?

    public init(localeStore: LocaleStore, notificationStore: NotificationStore) {
        self.localeStore = localeStore
        self.notificationStore = notificationStore
    }

    private var hasEntries: Bool {
        !notificationStore.savedNotifications.isEmpty
    }

    public var body: some View {
        ZStack {
            MainWindowScrollView {
                VStack(alignment: .leading, spacing: CrossPasteUISize.tiny) {
                    HStack {
                        Text(localeStore.t("notification_center"))
                            .font(theme.font(size: 14, weight: .semibold))
                            .foregroundStyle(theme.sectionTitleColor)
                        Spacer()
                        Button {
                            notificationStore.showClearConfirmDialog = true
                        } label: {
                            Text(localeStore.t("notification_center_clear_all"))
                                .font(theme.font(size: 13, weight: .medium))
                                .foregroundStyle(
                                    hasEntries && !notificationStore.isClearingSavedNotifications
                                        ? theme.primary
                                        : theme.onSurfaceVariant.opacity(0.4)
                                )
                        }
                        .buttonStyle(.plain)
                        .disabled(!hasEntries || notificationStore.isClearingSavedNotifications)
                    }
                    .padding(.top, CrossPasteUISize.tiny)
                    .padding(.horizontal, CrossPasteUISize.tiny)
                    .padding(.bottom, CrossPasteUISize.tiny3X)

                    if !notificationStore.isNotificationCenterLoaded && notificationStore.notificationCenterLoadFailed {
                        notificationAlertCard(
                            title: localeStore.t("notification_center_load_failed"),
                            type: .error
                        )
                        Button {
                            notificationStore.loadSavedNotifications()
                        } label: {
                            Text(localeStore.t("retry"))
                                .font(theme.font(size: 13, weight: .medium))
                                .foregroundStyle(theme.primary)
                        }
                        .buttonStyle(.plain)
                        .padding(.horizontal, CrossPasteUISize.tiny)
                    }

                    if notificationStore.notificationCenterClearFailed {
                        notificationAlertCard(
                            title: localeStore.t("notification_center_clear_failed"),
                            type: .error
                        )
                    }

                    if !notificationStore.isNotificationCenterLoaded && !notificationStore.notificationCenterLoadFailed {
                        ProgressView()
                            .progressViewStyle(.linear)
                            .frame(maxWidth: .infinity)
                            .padding(.vertical, CrossPasteUISize.small)
                    } else if notificationStore.savedNotifications.isEmpty {
                        Text(localeStore.t("notification_center_empty"))
                            .font(theme.font(size: 14, weight: .regular))
                            .foregroundStyle(theme.onSurfaceVariant)
                            .padding(CrossPasteUISize.tiny)
                    } else {
                        LazyVStack(alignment: .leading, spacing: CrossPasteUISize.small2X) {
                            ForEach(notificationStore.savedNotifications, id: \.id) { notice in
                                VStack(alignment: .leading, spacing: CrossPasteUISize.tiny3X) {
                                    Text(notice.relativeTime)
                                        .font(theme.font(size: 11, weight: .regular))
                                        .foregroundStyle(theme.onSurfaceVariant)
                                        .padding(.horizontal, CrossPasteUISize.tiny)

                                    savedNoticeCard(notice)
                                }
                            }
                        }
                    }
                }
                .padding(.horizontal, CrossPasteUISize.medium)
                .padding(.bottom, CrossPasteUISize.medium)
            }

            if notificationStore.showClearConfirmDialog {
                clearConfirmOverlay
            }
        }
        .onAppear {
            notificationStore.loadSavedNotifications()
            startRelativeTimeTimer()
        }
        .onDisappear {
            notificationStore.showClearConfirmDialog = false
            refreshTask?.cancel()
            refreshTask = nil
        }
        .onChange(of: notificationStore.savedNotifications.first?.createdAtMs) { _, _ in
            startRelativeTimeTimer()
        }
    }

    private func startRelativeTimeTimer() {
        refreshTask?.cancel()
        guard let newestMs = notificationStore.savedNotifications.first?.createdAtMs else {
            refreshTask = nil
            return
        }
        refreshTask = Task { @MainActor in
            while !Task.isCancelled {
                let nowMs = Int64(Date().timeIntervalSince1970 * 1000)
                let intervalNs: UInt64 = (nowMs - newestMs < 60_000) ? 1_000_000_000 : 30_000_000_000
                try? await Task.sleep(nanoseconds: intervalNs)
                guard !Task.isCancelled else { break }
                notificationStore.refreshSavedNotificationsLocalizationAndTimes()
            }
        }
    }

    private func savedNoticeCard(_ notice: SavedNotificationViewModel) -> some View {
        let style = styleFor(notice.messageType)
        let hasMessage = notice.message.map { !$0.isEmpty } ?? false
        return HStack(alignment: hasMessage ? .top : .center, spacing: CrossPasteUISize.small2X) {
            CrossPasteIconView(style.icon, size: 18)
                .foregroundStyle(style.iconColor)
                .padding(.top, hasMessage ? 2 : 0)

            VStack(alignment: .leading, spacing: 4) {
                Text(notice.title)
                    .font(theme.font(size: 14, weight: .medium))
                    .foregroundStyle(theme.onSurface)
                    .fixedSize(horizontal: false, vertical: true)
                if let message = notice.message, !message.isEmpty {
                    Text(message)
                        .font(theme.font(size: 12, weight: .regular))
                        .foregroundStyle(theme.onSurfaceVariant)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            Spacer(minLength: 0)
        }
        .padding(CrossPasteUISize.medium)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(theme.sectionCardBackground)
        .clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 12, style: .continuous)
                .stroke(theme.sectionCardBorder, lineWidth: CrossPasteUISize.tiny5X)
        )
    }

    private func notificationAlertCard(title: String, type: NotificationMessageType) -> some View {
        let style = styleFor(type)
        return HStack(spacing: CrossPasteUISize.small2X) {
            CrossPasteIconView(style.icon, size: 16)
                .foregroundStyle(style.iconColor)
            Text(title)
                .font(theme.font(size: 13, weight: .medium))
                .foregroundStyle(theme.onSurface)
            Spacer(minLength: 0)
        }
        .padding(CrossPasteUISize.small2X)
        .background(style.containerColor)
        .clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
    }

    private var clearConfirmOverlay: some View {
        ZStack {
            Color.black.opacity(theme.isDark ? 0.45 : 0.25)
                .ignoresSafeArea()
                .onTapGesture {
                    notificationStore.showClearConfirmDialog = false
                }

            VStack(alignment: .leading, spacing: CrossPasteUISize.medium) {
                Text(localeStore.t("notification_center_clear_all"))
                    .font(theme.font(size: 17, weight: .semibold))
                    .foregroundStyle(theme.onSurface)

                Text(localeStore.t("notification_center_clear_confirm"))
                    .font(theme.font(size: 13, weight: .regular))
                    .foregroundStyle(theme.onSurfaceVariant)
                    .fixedSize(horizontal: false, vertical: true)

                HStack(spacing: CrossPasteUISize.tiny) {
                    Spacer()
                    CrossPasteDialogButton(
                        title: localeStore.t("cancel"),
                        type: .text
                    ) {
                        notificationStore.showClearConfirmDialog = false
                    }
                    CrossPasteDialogButton(
                        title: localeStore.t("notification_center_clear_all"),
                        type: .error
                    ) {
                        notificationStore.showClearConfirmDialog = false
                        notificationStore.clearSavedNotifications()
                    }
                }
            }
            .padding(CrossPasteUISize.xLarge)
            .frame(width: 340)
            .background(theme.sectionCardBackground)
            .clipShape(RoundedRectangle(cornerRadius: 16, style: .continuous))
            .overlay(
                RoundedRectangle(cornerRadius: 16, style: .continuous)
                    .stroke(theme.outlineVariant, lineWidth: 1)
            )
            .shadow(color: Color.black.opacity(theme.isDark ? 0.5 : 0.18), radius: 20, x: 0, y: 8)
        }
    }

    private func styleFor(_ type: NotificationMessageType) -> (icon: CrossPasteIcon, iconColor: Color, containerColor: Color) {
        switch type {
        case .info:
            return (.infoFilled, theme.infoColor, theme.infoContainer)
        case .success:
            return (.checkCircleFilled, theme.successColor, theme.successContainer)
        case .warning:
            return (.warningFilled, theme.warningColor, theme.warningContainer)
        case .error:
            return (.errorFilled, theme.error, theme.errorContainer)
        }
    }
}
