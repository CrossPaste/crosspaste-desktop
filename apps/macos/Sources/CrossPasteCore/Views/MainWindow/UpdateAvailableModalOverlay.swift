import CrossPasteFFI
import SwiftUI

/// Modal dialog displayed over the Main Window when a newer release is available.
public struct UpdateAvailableModalOverlay: View {
    @ObservedObject public var localeStore: LocaleStore
    @ObservedObject public var updateStore: UpdateCheckStore

    @Environment(\.crossPasteTheme) private var theme

    public init(localeStore: LocaleStore, updateStore: UpdateCheckStore) {
        self.localeStore = localeStore
        self.updateStore = updateStore
    }

    public var body: some View {
        if updateStore.showUpdateDialog, let eval = updateStore.latestEvaluation, eval.hasUpdate {
            ZStack {
                Color.black.opacity(theme.isDark ? 0.45 : 0.25)
                    .ignoresSafeArea()
                    .onTapGesture {
                        updateStore.dismissDialog()
                    }

                VStack(alignment: .leading, spacing: CrossPasteUISize.medium) {
                    Text("\(localeStore.t("update_available")) v\(eval.latestVersion)")
                        .font(theme.font(size: 18, weight: .semibold))
                        .foregroundStyle(theme.onSurface)

                    Text(localeStore.t("update_available_dialog_desc"))
                        .font(theme.font(size: 13, weight: .regular))
                        .foregroundStyle(theme.onSurfaceVariant)
                        .fixedSize(horizontal: false, vertical: true)

                    HStack(spacing: CrossPasteUISize.tiny) {
                        Spacer()
                        CrossPasteDialogButton(
                            title: localeStore.t("later"),
                            type: .text
                        ) {
                            updateStore.dismissDialog()
                        }
                        CrossPasteDialogButton(
                            title: localeStore.t("update_download"),
                            type: .filled
                        ) {
                            updateStore.triggerUpdateAction()
                        }
                    }
                }
                .padding(CrossPasteUISize.xLarge)
                .frame(width: 360)
                .background(theme.sectionCardBackground)
                .clipShape(RoundedRectangle(cornerRadius: 16, style: .continuous))
                .overlay(
                    RoundedRectangle(cornerRadius: 16, style: .continuous)
                        .stroke(theme.outlineVariant, lineWidth: 1)
                )
                .shadow(color: Color.black.opacity(theme.isDark ? 0.5 : 0.18), radius: 20, x: 0, y: 8)
            }
            .transition(.opacity)
        }
    }
}
