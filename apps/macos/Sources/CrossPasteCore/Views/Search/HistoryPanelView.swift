import AppKit
import CrossPasteFFI
import SwiftUI

/// Isolated leaf overlay for the floating 36×36 "Back to start" button (`ToStartView.kt`) so
/// toggling visibility or hover never invalidates `HistoryPanelView`.
private struct ToStartButtonOverlay: View {
    @ObservedObject var state: ToStartVisibilityState
    let theme: CrossPasteTheme
    let helpText: String
    let onTap: () -> Void

    @State private var isHovered: Bool = false

    var body: some View {
        if state.isVisible {
            Button(action: onTap) {
                CrossPasteIconView(.arrowLeftAlt, size: 18)
                    .foregroundStyle(theme.primary.opacity(isHovered ? 1.0 : 0.5))
                    .frame(width: 36, height: 36)
                    .background(theme.surfaceContainerHighest.opacity(isHovered ? 1.0 : 0.5))
                    .clipShape(Circle())
                    .shadow(color: .black.opacity(0.18), radius: 4, y: 2)
            }
            .buttonStyle(.plain)
            .onHover { hovering in
                if isHovered != hovering {
                    isHovered = hovering
                }
            }
            .help(helpText)
            .padding(.trailing, 32)
            .padding(.bottom, 32 + SearchWindowMetrics.padding)
            .transition(.opacity)
        }
    }
}

/// Transparent full-window modal barrier over the Search Window while the Bubble Editor is open,
/// swallowing clicks/scrolls and triggering the bubble's attention flash (1:1 with Kotlin `BubbleModalBarrier`).
private struct BubbleModalBarrierView: NSViewRepresentable {
    let onPress: () -> Void

    func makeNSView(context: Context) -> BarrierNSView {
        let view = BarrierNSView()
        view.onPress = onPress
        return view
    }

    func updateNSView(_ nsView: BarrierNSView, context: Context) {
        nsView.onPress = onPress
    }

    final class BarrierNSView: NSView {
        var onPress: (() -> Void)?

        override func hitTest(_ point: NSPoint) -> NSView? {
            bounds.contains(point) ? self : nil
        }

        override func mouseDown(with event: NSEvent) {
            onPress?()
        }

        override func rightMouseDown(with event: NSEvent) {
            onPress?()
        }

        override func otherMouseDown(with event: NSEvent) {
            onPress?()
        }

        override func scrollWheel(with event: NSEvent) {
            // Swallow scroll events so the card strip cannot drift behind the open modal bubble.
        }
    }
}

/// 1:1 native SwiftUI port of Kotlin `SideSearchWindowContent` + `SideSearchInputView` +
/// `QuickPasteView` + `SearchTrailingIcon` + `SearchTagsView` + `SidePasteboardContentView` +
/// `ToStartView`.
public struct HistoryPanelView: View {
    @ObservedObject public var store: HistoryStore
    public let notificationStore: NotificationStore?
    public let focusToken: Int
    public let previousAppName: String?
    public let isBubbleOpen: Bool
    public let showTutorialButton: Bool
    public let onSelectPaste: (Int64, PasteWriteMode) -> Void
    public let onPasteSelected: (([Int64], PasteWriteMode) -> Void)?
    public let onOpenTutorial: () -> Void
    public let onClose: () -> Void
    public let onOpenSettings: () -> Void
    public let onOpenTypeMenu: (CGRect) -> Void
    public let onSearchFieldFrameChange: (CGRect) -> Void
    public let onEditPaste: (Int64, CGFloat?) -> Void
    public let onCardCenterXMapChange: ([Int64: CGFloat]) -> Void
    public let onRegisterCardCenterXResolver: ((@escaping @MainActor (Int64) -> CGFloat?) -> Void)?
    public let onBubbleItemsChanged: (() -> Void)?
    public let onRequestBubbleAttention: () -> Void
    /// Optional test hook invoked whenever `HistoryPanelView.body` evaluates.
    public let onBodyEvaluated: (() -> Void)?

    @ObservedObject private var systemAppearance: SystemAppearanceObserver
    private let pluginsStore: PluginsStore
    @State var tagDragState = TagDragReorderState<PasteTagViewModel>(initial: [])
    @State var tagFramesById: [Int64: CGRect] = [:]

    @ObservedObject var localeStore: LocaleStore
    @State var searchFieldFrame: CGRect = .zero
    @StateObject private var scrollBox = CardStripScrollStateBox()
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private var cardStripScrollController: HorizontalScrollController {
        scrollBox.controller
    }

    private var activeTheme: CrossPasteTheme {
        let isDark = CrossPasteFFI.resolveIsDark(
            themeMode: store.themeMode,
            isSystemDark: systemAppearance.isSystemDark
        )
        return CrossPasteTheme.resolve(isDark: isDark, fontFamily: store.uiFontFamily)
    }

    @MainActor
    public init(
        store: HistoryStore,
        notificationStore: NotificationStore? = nil,
        pluginsStore: PluginsStore? = nil,
        systemAppearance: SystemAppearanceObserver? = nil,
        focusToken: Int,
        previousAppName: String? = nil,
        isBubbleOpen: Bool = false,
        showTutorialButton: Bool = false,
        onSelectPaste: @escaping (Int64, PasteWriteMode) -> Void,
        onPasteSelected: (([Int64], PasteWriteMode) -> Void)? = nil,
        onOpenTutorial: @escaping () -> Void = {},
        onClose: @escaping () -> Void,
        onOpenSettings: @escaping () -> Void = {},
        onOpenTypeMenu: @escaping (CGRect) -> Void = { _ in },
        onSearchFieldFrameChange: @escaping (CGRect) -> Void = { _ in },
        onEditPaste: @escaping (Int64, CGFloat?) -> Void = { _, _ in },
        onCardCenterXMapChange: @escaping ([Int64: CGFloat]) -> Void = { _ in },
        onRegisterCardCenterXResolver: ((@escaping @MainActor (Int64) -> CGFloat?) -> Void)? = nil,
        onBubbleItemsChanged: (() -> Void)? = nil,
        onRequestBubbleAttention: @escaping () -> Void = {},
        onBodyEvaluated: (() -> Void)? = nil
    ) {
        self.store = store
        self.notificationStore = notificationStore
        self.pluginsStore = pluginsStore ?? PluginsStore()
        self._localeStore = ObservedObject(wrappedValue: store.localeStore)
        self._systemAppearance = ObservedObject(wrappedValue: systemAppearance ?? .shared)
        self.focusToken = focusToken
        self.previousAppName = previousAppName
        self.isBubbleOpen = isBubbleOpen
        self.showTutorialButton = showTutorialButton
        self.onSelectPaste = onSelectPaste
        self.onPasteSelected = onPasteSelected
        self.onOpenTutorial = onOpenTutorial
        self.onClose = onClose
        self.onOpenSettings = onOpenSettings
        self.onOpenTypeMenu = onOpenTypeMenu
        self.onSearchFieldFrameChange = onSearchFieldFrameChange
        self.onEditPaste = onEditPaste
        self.onCardCenterXMapChange = onCardCenterXMapChange
        self.onRegisterCardCenterXResolver = onRegisterCardCenterXResolver
        self.onBubbleItemsChanged = onBubbleItemsChanged
        self.onRequestBubbleAttention = onRequestBubbleAttention
        self.onBodyEvaluated = onBodyEvaluated
    }

    public var body: some View {
        let _ = onBodyEvaluated?()
        let metrics = SearchWindowMetrics(searchWindowHeight: store.searchWindowHeight)
        let theme = activeTheme

        ZStack(alignment: .topLeading) {
            VStack(spacing: 0) {
                topBar(theme: theme)
                horizontalCardStrip(metrics: metrics, theme: theme)
            }
            .frame(maxWidth: .infinity, minHeight: metrics.windowHeight, maxHeight: metrics.windowHeight)

            if let notificationStore {
                NotificationToastOverlay(notificationStore: notificationStore, topPadding: 8)
            }

            if isBubbleOpen {
                BubbleModalBarrierView(onPress: onRequestBubbleAttention)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
        .coordinateSpace(name: "SearchWindowSpace")
        .environment(\.crossPasteTheme, theme)
        .environment(\.crossPasteFontFamily, store.uiFontFamily)
        .environment(\.layoutDirection, localeStore.swiftUILayoutDirection)
        .environment(\.colorScheme, theme.colorScheme)
        .preferredColorScheme(theme.colorScheme)
        .onPreferenceChange(SearchFieldFramePreferenceKey.self) { frame in
            if searchFieldFrame != frame {
                searchFieldFrame = frame
            }
            onSearchFieldFrameChange(frame)
        }
        .overlay(alignment: .top) {
            if let banner = store.bannerMessage, !banner.isEmpty {
                toastBanner(banner, theme: theme)
                    .padding(.top, 8)
            }
        }
        .onAppear {
            tagDragState.syncFromSource(store.tags)
            scrollBox.toStartState.updateCardMetrics(
                cardSize: metrics.cardSize,
                spacing: SearchWindowMetrics.padding,
                isRightToLeft: localeStore.swiftUILayoutDirection == .rightToLeft
            )
            let activeStore = store
            let activeLocaleStore = localeStore
            let activeController = scrollBox.controller
            onRegisterCardCenterXResolver? { pasteId in
                guard let index = activeStore.items.firstIndex(where: { $0.id == pasteId }) else {
                    return nil
                }
                let currentMetrics = SearchWindowMetrics(searchWindowHeight: activeStore.searchWindowHeight)
                return activeController.cardCenterX(
                    at: index,
                    cardSize: currentMetrics.cardSize,
                    spacing: SearchWindowMetrics.padding,
                    isRightToLeft: activeLocaleStore.swiftUILayoutDirection == .rightToLeft
                )
            }
        }
        .onChange(of: store.tags) { _, newTags in
            tagDragState.syncFromSource(newTags)
        }
        .onChange(of: store.searchWindowHeight) { _, newHeight in
            let updated = SearchWindowMetrics(searchWindowHeight: newHeight)
            scrollBox.toStartState.updateCardMetrics(
                cardSize: updated.cardSize,
                spacing: SearchWindowMetrics.padding,
                isRightToLeft: localeStore.swiftUILayoutDirection == .rightToLeft
            )
        }
        .onChange(of: localeStore.swiftUILayoutDirection) { _, newDirection in
            scrollBox.toStartState.updateCardMetrics(
                cardSize: metrics.cardSize,
                spacing: SearchWindowMetrics.padding,
                isRightToLeft: newDirection == .rightToLeft
            )
        }
        .onChange(of: store.items) { _, _ in
            if isBubbleOpen {
                onBubbleItemsChanged?()
            }
        }
        .onChange(of: focusToken) { _, _ in
            cardStripScrollController.resetVisibility()
            scrollBox.toStartState.reset()
        }
        .onChange(of: store.items.isEmpty) { _, isEmpty in
            if isEmpty {
                cardStripScrollController.resetVisibility()
                scrollBox.toStartState.reset()
            }
        }
        .sheet(
            isPresented: Binding(
                get: { store.activeDetail != nil },
                set: { presented in
                    if !presented {
                        store.closeDetail()
                    }
                }
            )
        ) {
            if let detail = store.activeDetail {
                PasteDetailSheetView(
                    detail: detail,
                    tags: store.tags,
                    relativeTime: store.relativeTimeLabel(for: detail.id),
                    isDownloadingOriginal: store.downloadingOriginalPasteIds.contains(detail.id),
                    downloadProgress: store.syncProgress(for: detail.id),
                    localeStore: localeStore,
                    onCopy: {
                        store.copyPaste(pasteId: detail.id)
                    },
                    onPaste: { mode in
                        store.closeDetail()
                        onSelectPaste(detail.id, mode)
                    },
                    onToggleTag: { tagId in
                        store.togglePasteTag(pasteId: detail.id, tagId: tagId)
                    },
                    onDownloadOriginal: {
                        store.downloadCloudOriginalImage(pasteId: detail.id)
                    },
                    onDelete: {
                        store.deletePaste(pasteId: detail.id)
                    },
                    onClose: {
                        store.closeDetail()
                    }
                )
                .environment(\.crossPasteTheme, theme)
                .environment(\.colorScheme, theme.colorScheme)
                .preferredColorScheme(theme.colorScheme)
            }
        }
        .sheet(item: $store.activeColorEdit) { target in
            ColorPickerSheetView(
                initialArgb: target.initialArgb,
                localeStore: localeStore,
                onSave: { newArgb in
                    store.saveEditedColor(
                        pasteId: target.pasteId,
                        newArgb: newArgb,
                        originalArgb: target.initialArgb
                    )
                },
                onCancel: {
                    store.closeColorPicker()
                }
            )
            .environment(\.crossPasteTheme, theme)
            .environment(\.colorScheme, theme.colorScheme)
            .preferredColorScheme(theme.colorScheme)
        }
    }

    // MARK: - Horizontal Card Strip (matching SidePasteboardContentView.kt + ToStartView.kt)

    private func horizontalCardStrip(metrics: SearchWindowMetrics, theme: CrossPasteTheme) -> some View {
        ZStack(alignment: .bottom) {
            Group {
                if store.items.isEmpty {
                    emptyState(theme: theme)
                        .padding(.bottom, SearchWindowMetrics.padding)
                } else {
                    VirtualizedHorizontalCardStripView(
                        store: store,
                        pluginsStore: pluginsStore,
                        localeStore: localeStore,
                        scrollController: cardStripScrollController,
                        metrics: metrics,
                        theme: theme,
                        colorScheme: theme.isDark ? .dark : .light,
                        fontFamily: store.uiFontFamily,
                        layoutDirection: localeStore.swiftUILayoutDirection,
                        reduceMotion: reduceMotion,
                        items: store.items,
                        selectedPasteIds: Set(store.selectedPasteIds),
                        showTop9Badges: store.showTop9Badges,
                        relativeTimeLabels: store.relativeTimeLabels,
                        syncProgressByPasteId: store.syncProgressByPasteId,
                        downloadingOriginalPasteIds: store.downloadingOriginalPasteIds,
                        editingCardTitlePasteId: store.editingCardTitlePasteId,
                        isSearchWindowVisible: store.isSubscribed,
                        hasMore: store.hasMore,
                        isLoadingMore: store.isLoadingMore,
                        itemRemovalRevision: store.itemRemovalRevision,
                        scrollToTopToken: store.scrollToTopToken,
                        scrollToTopAnimated: store.scrollToTopAnimated,
                        scrollToSelectionRequest: store.scrollToSelectionRequest,
                        localeCode: localeStore.snapshot.locale,
                        onSelectPaste: onSelectPaste,
                        onEditPaste: onEditPaste
                    )
                }
            }

            if !store.items.isEmpty {
                HorizontalStripScrollbarView(controller: cardStripScrollController)
            }
        }
        .overlay(alignment: .bottomTrailing) {
            ToStartButtonOverlay(
                state: scrollBox.toStartState,
                theme: theme,
                helpText: localeStore.t("scroll_to_top")
            ) {
                store.scrollToStart()
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private func emptyState(theme: CrossPasteTheme) -> some View {
        let hasFilters = !store.searchText.isEmpty || store.selectedKind != nil || store.selectedTagId != nil
        return VStack(spacing: 8) {
            if hasFilters {
                CrossPasteIconView(.contentPaste, size: 28)
                    .foregroundStyle(theme.onSurfaceVariant)
                Text(localeStore.t("no_matching_items"))
                    .font(theme.font(size: 13, weight: .medium))
                    .foregroundStyle(theme.onSurfaceVariant)
                Button(localeStore.t("clear_filters")) {
                    store.clearFilters()
                }
                .buttonStyle(.link)
                .font(theme.font(size: 12))
            } else {
                // 1:1 with Kotlin `PasteEmptyScreenView.kt`: centered `titleLarge` (22 pt)
                // `onSurface` text, no icon.
                Text(localeStore.t("no_pasteboard_activity_detected_yet"))
                    .font(theme.font(size: 22))
                    .foregroundStyle(theme.onSurface)
                    .multilineTextAlignment(.center)
                    .padding(.horizontal, 24)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private func toastBanner(_ message: String, theme: CrossPasteTheme) -> some View {
        HStack(spacing: 6) {
            CrossPasteIconView(.infoFilled, size: 14)
                .foregroundStyle(theme.primary)
            Text(message)
                .font(theme.font(size: 11, weight: .medium))
                .foregroundStyle(theme.onSurface)
                .lineLimit(1)
            Button {
                store.bannerMessage = nil
            } label: {
                CrossPasteIconView(.close, size: 12)
                    .foregroundStyle(theme.onSurfaceVariant)
            }
            .buttonStyle(.plain)
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 5)
        .background(theme.surfaceBright)
        .clipShape(Capsule())
        .overlay(
            Capsule().strokeBorder(theme.outlineVariant, lineWidth: 1)
        )
        .shadow(color: .black.opacity(0.14), radius: 4, y: 2)
    }

    func pasteCurrentSelection(mode: PasteWriteMode) {
        let selectedIds = store.selectedCards.map(\.id)
        guard !selectedIds.isEmpty else { return }
        if let onPasteSelected {
            onPasteSelected(selectedIds, mode)
        } else if let firstId = selectedIds.first {
            onSelectPaste(firstId, mode)
        }
    }

    func handleKeyCommand(_ command: IMEKeyCommand) {
        switch command {
        case .moveUp:
            break
        case .moveLeft:
            store.moveSelection(delta: -1)
        case .moveDown:
            store.focusZone(.pasteList)
        case .moveRight:
            if store.isSearchCaretAtEnd {
                store.focusZone(.typeFilter)
            } else {
                store.moveSelection(delta: 1)
            }
        case let .submit(primaryOnly):
            pasteCurrentSelection(mode: primaryOnly ? .primaryOnly : .default)
        case .cancel:
            if store.isTypeMenuOpen {
                store.closeTypeMenu()
            } else if store.activeColorEdit != nil {
                store.closeColorPicker()
            } else if store.activeDetail != nil {
                store.closeDetail()
            } else {
                onClose()
            }
        }
    }
}
