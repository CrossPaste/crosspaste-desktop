import AppKit
import CrossPasteFFI
import SwiftUI

/// Observable visual state for the floating Paste Panel button (hover, open panel, size, theme).
@MainActor
public final class PastePanelButtonState: ObservableObject {
    @Published public var isHovered: Bool = false
    @Published public var isPanelOpen: Bool = false
    @Published public var buttonSize: CGFloat = PastePanelMetrics.normalButtonSize
    @Published public var themeMode: ThemeMode = .system

    public init() {}
}

/// 1:1 SwiftUI port of Kotlin `PastePanelButtonContent.kt`:
/// round translucent brand-gradient circle with the white CrossPaste clipboard glyph (`0.55` scale).
/// Renders at `1.0` alpha while hovered or while the Quick Paste Panel is open, and `0.6` at rest.
public struct PastePanelButtonView: View {
    @ObservedObject public var state: PastePanelButtonState
    @ObservedObject public var localeStore: LocaleStore
    @ObservedObject private var systemAppearance: SystemAppearanceObserver

    @MainActor
    public init(
        state: PastePanelButtonState,
        localeStore: LocaleStore,
        systemAppearance: SystemAppearanceObserver? = nil
    ) {
        self.state = state
        self.localeStore = localeStore
        self._systemAppearance = ObservedObject(wrappedValue: systemAppearance ?? .shared)
    }

    private var theme: CrossPasteTheme {
        CrossPasteTheme.resolve(
            themeMode: state.themeMode,
            isSystemDark: systemAppearance.isSystemDark
        )
    }

    private var effectiveAlpha: Double {
        (state.isHovered || state.isPanelOpen) ? 1.0 : Double(PastePanelMetrics.buttonIdleAlpha)
    }

    public var body: some View {
        let size = state.buttonSize
        let glyphSize = size * PastePanelMetrics.buttonGlyphFraction
        ZStack {
            Circle()
                .fill(theme.brandGradient)
            CrossPasteGlyphCanvas(progress: 1.0, color: .white)
                .frame(width: glyphSize, height: glyphSize)
        }
        .frame(width: size, height: size)
        .clipShape(Circle())
        .opacity(effectiveAlpha)
        .animation(.easeInOut(duration: 0.16), value: effectiveAlpha)
        .accessibilityLabel(localeStore.t("paste_panel"))
    }
}

/// 1:1 SwiftUI port of Kotlin `PastePanelContent.kt`:
/// `300 × 420` rounded acrylic panel listing clipboard history newest-first with `44 pt` rows,
/// source/type leading icons, single-line ellipsis previews, lingering vertical overlay scrollbar,
/// infinite pagination, and an embedded `NotificationToastOverlay`.
public struct PastePanelContentView: View {
    @ObservedObject public var store: PastePanelStore
    @ObservedObject public var localeStore: LocaleStore
    @ObservedObject public var notificationStore: NotificationStore

    @ObservedObject private var systemAppearance: SystemAppearanceObserver

    @MainActor
    public init(
        store: PastePanelStore,
        localeStore: LocaleStore,
        notificationStore: NotificationStore,
        systemAppearance: SystemAppearanceObserver? = nil
    ) {
        self.store = store
        self.localeStore = localeStore
        self.notificationStore = notificationStore
        self._systemAppearance = ObservedObject(wrappedValue: systemAppearance ?? .shared)
    }

    private var theme: CrossPasteTheme {
        let isDark = CrossPasteFFI.resolveIsDark(
            themeMode: store.themeMode,
            isSystemDark: systemAppearance.isSystemDark
        )
        return CrossPasteTheme.resolve(isDark: isDark, fontFamily: store.uiFontFamily)
    }

    public var body: some View {
        let activeTheme = theme
        let shape = RoundedRectangle(cornerRadius: PastePanelMetrics.panelCornerRadius, style: .continuous)

        ZStack {
            if store.items.isEmpty {
                emptyState(theme: activeTheme)
            } else {
                MainWindowScrollView {
                    LazyVStack(spacing: 0) {
                        ForEach(Array(store.items.enumerated()), id: \.element.id) { index, card in
                            PastePanelRowView(
                                card: card,
                                localizedTypeName: localeStore.pasteKindTitle(for: card.kind),
                                highlighted: card.id == store.highlightedPasteId,
                                onClick: {
                                    store.paste(item: card)
                                }
                            )
                            .onAppear {
                                let total = store.items.count
                                if total > 0 && index >= total - PastePanelMetrics.loadMoreThreshold {
                                    store.loadMore()
                                }
                            }
                        }
                    }
                }
            }

            // Mirrors Kotlin `PastePanelContent.kt`: the panel keeps focus on the target app,
            // so it hosts its own toast overlay for manual-paste hints.
            NotificationToastOverlay(
                notificationStore: notificationStore,
                topPadding: 8
            )
        }
        .frame(
            width: PastePanelMetrics.panelSize.width,
            height: PastePanelMetrics.panelSize.height
        )
        .background(activeTheme.generalBackground.opacity(Double(PastePanelMetrics.acrylicTintAlpha)))
        .clipShape(shape)
        .environment(\.crossPasteTheme, activeTheme)
        .environment(\.crossPasteFontFamily, activeTheme.fontFamily)
        .environment(\.layoutDirection, localeStore.swiftUILayoutDirection)
        .environment(\.colorScheme, activeTheme.colorScheme)
        .preferredColorScheme(activeTheme.colorScheme)
    }

    private func emptyState(theme: CrossPasteTheme) -> some View {
        Text(localeStore.t("no_pasteboard_activity_detected_yet"))
            .font(theme.font(size: 14, weight: .regular))
            .foregroundStyle(theme.onSurfaceVariant)
            .multilineTextAlignment(.center)
            .lineLimit(3)
            .frame(maxWidth: PastePanelMetrics.panelSize.width * 0.8)
            .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}

private struct PastePanelRowView: View {
    let card: PasteCardViewModel
    let localizedTypeName: String
    let highlighted: Bool
    let onClick: () -> Void

    @Environment(\.crossPasteTheme) private var theme
    @State private var isHovered: Bool = false

    private var rowBackground: Color {
        if highlighted {
            return theme.primaryContainer
        }
        if isHovered {
            return theme.onSurface.opacity(0.06)
        }
        return Color.clear
    }

    private var textColor: Color {
        highlighted ? theme.onPrimaryContainer : theme.onSurface
    }

    var body: some View {
        let title = DisplayTextBounds.boundedLabel(
            PastePanelRowFormatter.rowTitle(for: card, localizedTypeName: localizedTypeName)
        )
        Button(action: onClick) {
            HStack(spacing: PastePanelMetrics.rowIconTextSpacing) {
                PastePanelRowIconView(card: card)

                Text(title)
                    .font(theme.font(size: 14, weight: .regular))
                    .foregroundStyle(textColor)
                    .lineLimit(1)
                    .truncationMode(.tail)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            .padding(.horizontal, PastePanelMetrics.rowHorizontalPadding)
            .frame(maxWidth: .infinity)
            .frame(height: PastePanelMetrics.rowHeight)
            .background(rowBackground)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .onHover { hovering in
            isHovered = hovering
        }
    }
}

private struct PastePanelRowIconView: View {
    let card: PasteCardViewModel
    @Environment(\.crossPasteTheme) private var theme

    private var typeIcon: some View {
        let colors = SearchWindowMetrics.defaultTypeIconColors(for: card.kind, isDark: theme.isDark)
        let tint = ColorFormatting.swiftUIColor(fromArgb: colors.foregroundArgb)
        return CrossPasteIconView(
            SearchWindowMetrics.icon(for: card.kind),
            size: PastePanelMetrics.rowIconSize
        )
        .foregroundStyle(tint)
        .frame(width: PastePanelMetrics.rowIconSize, height: PastePanelMetrics.rowIconSize)
    }

    var body: some View {
        if let iconPath = card.sourceIconPath, !iconPath.isEmpty {
            AsyncCachedImage(
                path: iconPath,
                maxPixelSize: 64,
                placeholder: { typeIcon },
                failure: { typeIcon }
            )
            .frame(width: PastePanelMetrics.rowIconSize, height: PastePanelMetrics.rowIconSize)
            .clipShape(RoundedRectangle(cornerRadius: 4, style: .continuous))
        } else {
            typeIcon
        }
    }
}
