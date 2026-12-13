import CrossPasteFFI
import SwiftUI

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
