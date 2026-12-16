import AppKit
import CrossPasteFFI
import ObjectiveC
import SwiftUI

/// Single-line AppKit text field for inline card title editing with automatic focus, select-all,
/// Enter/focus-loss commit, and Escape cancellation, matching Kotlin `SidePasteTitleView.kt`.
private struct InlineTitleTextField: NSViewRepresentable {
    @Binding var text: String
    let textColor: NSColor
    let fontSize: CGFloat
    let onCommit: () -> Void
    let onCancel: () -> Void

    @Environment(\.crossPasteFontFamily) private var fontFamily

    func makeCoordinator() -> Coordinator {
        Coordinator(parent: self)
    }

    func makeNSView(context: Context) -> NSTextField {
        let field = NSTextField()
        field.isBordered = false
        field.isBezeled = false
        field.drawsBackground = false
        field.focusRingType = .none
        field.font = CrossPasteFontResolver.nsFont(familyName: fontFamily, size: fontSize, weight: .medium)
        field.textColor = textColor
        field.usesSingleLineMode = true
        field.lineBreakMode = .byTruncatingTail
        field.delegate = context.coordinator
        field.stringValue = text
        return field
    }

    func updateNSView(_ nsView: NSTextField, context: Context) {
        context.coordinator.parent = self
        nsView.textColor = textColor
        let desiredFont = CrossPasteFontResolver.nsFont(familyName: fontFamily, size: fontSize, weight: .medium)
        if nsView.font != desiredFont {
            nsView.font = desiredFont
        }
        if !context.coordinator.didAutoFocus {
            context.coordinator.didAutoFocus = true
            DispatchQueue.main.async {
                guard let window = nsView.window else { return }
                window.makeFirstResponder(nsView)
                if let editor = nsView.currentEditor() {
                    editor.selectAll(nil)
                }
            }
        }
    }

    final class Coordinator: NSObject, NSTextFieldDelegate {
        var parent: InlineTitleTextField
        var didAutoFocus = false
        private var finished = false

        init(parent: InlineTitleTextField) {
            self.parent = parent
        }

        func controlTextDidChange(_ obj: Notification) {
            guard let field = obj.object as? NSTextField else { return }
            parent.text = field.stringValue
        }

        func controlTextDidEndEditing(_ obj: Notification) {
            guard !finished else { return }
            finished = true
            parent.onCommit()
        }

        func control(
            _ control: NSControl,
            textView: NSTextView,
            doCommandBy commandSelector: Selector
        ) -> Bool {
            if textView.hasMarkedText() {
                return false
            }
            if commandSelector == #selector(NSResponder.insertNewline(_:))
                || commandSelector == #selector(NSResponder.insertLineBreak(_:))
            {
                guard !finished else { return true }
                finished = true
                parent.onCommit()
                return true
            }
            if commandSelector == #selector(NSResponder.cancelOperation(_:)) {
                guard !finished else { return true }
                finished = true
                parent.onCancel()
                return true
            }
            return false
        }
    }
}

/// Non-observable reference box storing the last resolved thumbnail image for a card path so drag
/// snapshot rendering reuses the currently visible image even if `ImageCache`'s `NSCache` evicts it.
private final class SnapshotImageBox {
    private var path: String?
    private var image: NSImage?

    func store(_ image: NSImage, forPath path: String) {
        self.path = path
        self.image = image
    }

    func image(forPath path: String?) -> NSImage? {
        guard let path, self.path == path else { return nil }
        return image
    }

    func clear() {
        path = nil
        image = nil
    }
}

/// Non-observable tracker preventing duplicate in-flight or completed `getPasteDetail` requests
/// when unrelated card task inputs (such as theme or search window preview height) change, while
/// allowing empty/partial multi-file preloads to retry on a subsequent appearance.
private final class CardDetailRequestTracker {
    var isOnScreen: Bool = false
    var lastMultiFileDragKey: String?
    var inFlightMultiFileDragKey: String?
    var reappearedDuringInFlight: Bool = false
    var isMultiFileDragComplete: Bool = false
    var lastLargeRtfKey: String?
    private var activeLoadTokens: [ImageLoadToken] = []

    func track(_ token: ImageLoadToken?) {
        if let token {
            activeLoadTokens.append(token)
        }
    }

    func cancelActiveLoadTokens() {
        guard !activeLoadTokens.isEmpty else { return }
        let tokens = activeLoadTokens
        activeLoadTokens.removeAll(keepingCapacity: false)
        for token in tokens {
            token.cancel()
        }
    }
}

/// Pure layout/color helpers for Kotlin `PasteProgressbar.kt` + `PreSidePreviewView.kt`.
public enum PasteProgressBarMetrics {
    /// Exact Kotlin `Color(0xFFC3FF93)` filled progress bar tint.
    public static let filledColorArgb: UInt32 = 0xFFC3_FF93
    public static let filledColor: Color = Color(argb: filledColorArgb)
    /// Bottom skeleton body corner radius (`AppUISize.mediumRoundedCornerShape` = `16 pt`).
    public static let skeletonBodyCornerRadius: CGFloat = CrossPasteUISize.medium
    /// Bottom skeleton body outer inset (`AppUISize.medium` = `16 pt`).
    public static let skeletonBodyPadding: CGFloat = CrossPasteUISize.medium

    /// Clamps raw progress values into `0.0...1.0`, mapping non-finite values to `0.0`.
    public static func clampedFraction(_ raw: Float) -> Float {
        guard raw.isFinite else { return 0.0 }
        return min(max(raw, 0.0), 1.0)
    }
}

/// 1:1 native SwiftUI port of Kotlin `PasteProgressbar.kt`: horizontal split fill inside the
/// top header bar (`#FFC3FF93` filled leading region + `theme.background` remaining region).
public struct PasteProgressBarView: View {
    public let progress: Float
    public let forDragSnapshot: Bool

    @Environment(\.crossPasteTheme) private var theme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    public init(progress: Float, forDragSnapshot: Bool = false) {
        self.progress = progress
        self.forDragSnapshot = forDragSnapshot
    }

    public var body: some View {
        let fraction = CGFloat(PasteProgressBarMetrics.clampedFraction(progress))
        GeometryReader { geo in
            let filledWidth = max(0, min(geo.size.width, geo.size.width * fraction))
            HStack(spacing: 0) {
                if filledWidth > 0 {
                    Rectangle()
                        .fill(PasteProgressBarMetrics.filledColor)
                        .frame(width: filledWidth, height: geo.size.height)
                }
                if filledWidth < geo.size.width {
                    Rectangle()
                        .fill(theme.background)
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                }
            }
            .animation(
                (forDragSnapshot || reduceMotion) ? nil : .linear(duration: 0.12),
                value: fraction
            )
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("Sync progress")
        .accessibilityValue("\(Int((PasteProgressBarMetrics.clampedFraction(progress) * 100).rounded()))%")
    }
}

/// Subtle animated shimmer sweep matching `com.valentinilk.shimmer.shimmer()` on `PreSidePreviewView`.
/// Automatically disables animation when Reduce Motion is enabled or rendering a static drag snapshot.
private struct CardShimmerModifier: ViewModifier {
    let isActive: Bool
    @State private var phase: CGFloat = -1.0

    func body(content: Content) -> some View {
        content
            .overlay {
                if isActive {
                    GeometryReader { geo in
                        let bandWidth = max(geo.size.width * 0.7, 64)
                        LinearGradient(
                            stops: [
                                .init(color: .clear, location: 0.0),
                                .init(color: Color.white.opacity(0.28), location: 0.5),
                                .init(color: .clear, location: 1.0),
                            ],
                            startPoint: .topLeading,
                            endPoint: .bottomTrailing
                        )
                        .frame(width: bandWidth, height: geo.size.height * 1.4)
                        .offset(x: phase * (geo.size.width + bandWidth) - bandWidth * 0.5)
                        .frame(width: geo.size.width, height: geo.size.height, alignment: .leading)
                    }
                    .allowsHitTesting(false)
                    .onAppear {
                        phase = -1.0
                        withAnimation(.linear(duration: 1.15).repeatForever(autoreverses: false)) {
                            phase = 1.25
                        }
                    }
                }
            }
            .clipped()
    }
}

/// 1:1 native SwiftUI port of Kotlin `PreSidePreviewView.kt`: full-card `LOADING` skeleton with
/// a `60 pt` (scaled `metrics.cardTitleHeight`) top header bar showing either `PasteProgressBarView`
/// (when live sync progress is active) or a shimmer header block, plus a `16 pt`-inset rounded
/// skeleton body block below.
public struct PreSidePreviewView: View {
    public let metrics: SearchWindowMetrics
    public let progress: Float?
    public let forDragSnapshot: Bool

    @Environment(\.crossPasteTheme) private var theme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    public init(
        metrics: SearchWindowMetrics,
        progress: Float? = nil,
        forDragSnapshot: Bool = false
    ) {
        self.metrics = metrics
        self.progress = progress
        self.forDragSnapshot = forDragSnapshot
    }

    public var body: some View {
        VStack(spacing: 0) {
            ZStack {
                Rectangle()
                    .fill(theme.pasteShimmerColor)

                if let progress {
                    PasteProgressBarView(progress: progress, forDragSnapshot: forDragSnapshot)
                }
            }
            .frame(maxWidth: .infinity)
            .frame(height: metrics.cardTitleHeight)

            RoundedRectangle(
                cornerRadius: PasteProgressBarMetrics.skeletonBodyCornerRadius,
                style: .continuous
            )
            .fill(theme.pasteShimmerColor)
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .padding(PasteProgressBarMetrics.skeletonBodyPadding)
        }
        .frame(width: metrics.cardSize, height: metrics.cardSize)
        .background(theme.pasteBackground)
        .modifier(CardShimmerModifier(isActive: !forDragSnapshot && !reduceMotion))
    }
}

/// Lightweight hover chrome wrapper that isolates `@State isHovered` from `PasteCardRowView` so
/// cards sliding under a stationary pointer during horizontal scrolling never re-evaluate card
/// title/content subtrees.
private struct CardHoverChromeShell<Content: View>: View {
    let cardSize: CGFloat
    let isSelected: Bool
    let pasteBackground: Color
    let importantColor: Color
    let outlineColor: Color
    let lightBorderColor: Color
    let content: Content

    @State private var isHovered: Bool = false

    init(
        cardSize: CGFloat,
        isSelected: Bool,
        pasteBackground: Color,
        importantColor: Color,
        outlineColor: Color,
        lightBorderColor: Color,
        @ViewBuilder content: () -> Content
    ) {
        self.cardSize = cardSize
        self.isSelected = isSelected
        self.pasteBackground = pasteBackground
        self.importantColor = importantColor
        self.outlineColor = outlineColor
        self.lightBorderColor = lightBorderColor
        self.content = content()
    }

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: SearchWindowMetrics.cardCornerRadius, style: .continuous)
        ZStack {
            shape
                .fill(pasteBackground)
                .shadow(color: .black.opacity(isHovered ? 0.18 : 0.08), radius: isHovered ? 4 : 1.5, y: 1)

            content

            shape
                .strokeBorder(
                    isSelected ? importantColor : (isHovered ? outlineColor.opacity(0.24) : lightBorderColor),
                    lineWidth: isSelected ? SearchWindowMetrics.selectionBorderWidth : 0.5
                )
                .allowsHitTesting(false)
        }
        .frame(width: cardSize, height: cardSize)
        .contentShape(shape)
        .onHover { hovering in
            if isHovered != hovering {
                isHovered = hovering
            }
        }
    }
}

/// AppKit action target and `Tags` submenu delegate for lazily-built `PasteCardRowView` context menus.
@MainActor
private final class PasteCardNativeMenuController: NSObject, NSMenuDelegate {
    private static var menuAssociationKey: UInt8 = 0

    private let actionsByItemId: [ObjectIdentifier: () -> Void]
    private var dynamicActionsByItemId: [ObjectIdentifier: () -> Void] = [:]
    private weak var tagsMenu: NSMenu?
    private let tagsProvider: () -> [PasteTagViewModel]
    private let pasteTagsStateProvider: () -> PasteTagsLoadState
    private let localeStore: LocaleStore
    private let onToggleTag: (Int64) -> Void
    private let onRetryLoadTags: () -> Void
    private let onRequestLoadTags: (() -> Void)?
    private let onObservePasteTagsChange: ((@escaping @MainActor (PasteTagsLoadState) -> Void) -> (() -> Void))?
    private var cancelTagsObservation: (() -> Void)?

    init(
        actionsByItemId: [ObjectIdentifier: () -> Void],
        tagsMenu: NSMenu?,
        tagsProvider: @escaping () -> [PasteTagViewModel],
        pasteTagsStateProvider: @escaping () -> PasteTagsLoadState,
        localeStore: LocaleStore,
        onToggleTag: @escaping (Int64) -> Void,
        onRetryLoadTags: @escaping () -> Void,
        onRequestLoadTags: (() -> Void)?,
        onObservePasteTagsChange: ((@escaping @MainActor (PasteTagsLoadState) -> Void) -> (() -> Void))?
    ) {
        self.actionsByItemId = actionsByItemId
        self.tagsMenu = tagsMenu
        self.tagsProvider = tagsProvider
        self.pasteTagsStateProvider = pasteTagsStateProvider
        self.localeStore = localeStore
        self.onToggleTag = onToggleTag
        self.onRetryLoadTags = onRetryLoadTags
        self.onRequestLoadTags = onRequestLoadTags
        self.onObservePasteTagsChange = onObservePasteTagsChange
        super.init()
    }

    deinit {
        cancelTagsObservation?()
    }

    /// Associates this controller with `menu` so it lives exactly as long as the `NSMenu` with zero
    /// reference cycles (even if `menu(for:)` is inspected without opening the menu).
    func attach(to menu: NSMenu) {
        menu.delegate = self
        objc_setAssociatedObject(menu, &Self.menuAssociationKey, self, .OBJC_ASSOCIATION_RETAIN_NONATOMIC)
    }

    @objc func handleAction(_ sender: NSMenuItem) {
        let key = ObjectIdentifier(sender)
        if let action = actionsByItemId[key] ?? dynamicActionsByItemId[key] {
            action()
        }
    }

    func menuNeedsUpdate(_ menu: NSMenu) {
        guard menu === tagsMenu else { return }
        rebuildTagsSubmenu(menu)
    }

    func menuWillOpen(_ menu: NSMenu) {
        guard menu === tagsMenu else { return }
        if case .loading = pasteTagsStateProvider() {
            onRequestLoadTags?()
            if cancelTagsObservation == nil, let onObservePasteTagsChange {
                cancelTagsObservation = onObservePasteTagsChange { [weak self, weak menu] _ in
                    guard let self, let menu else { return }
                    self.rebuildTagsSubmenu(menu)
                }
            }
        }
    }

    func menuDidClose(_ menu: NSMenu) {
        cancelTagsObservation?()
        cancelTagsObservation = nil
    }

    func rebuildTagsSubmenu(_ menu: NSMenu) {
        menu.removeAllItems()
        dynamicActionsByItemId.removeAll(keepingCapacity: true)

        let tags = tagsProvider()
        guard !tags.isEmpty else {
            let emptyItem = NSMenuItem(title: localeStore.t("no_tags"), action: nil, keyEquivalent: "")
            emptyItem.isEnabled = false
            menu.addItem(emptyItem)
            return
        }

        switch pasteTagsStateProvider() {
        case .loading:
            let loadingItem = NSMenuItem(title: localeStore.t("loading"), action: nil, keyEquivalent: "")
            loadingItem.isEnabled = false
            menu.addItem(loadingItem)
            for tag in tags {
                let item = makeTagMenuItem(tag: tag, isChecked: false, isEnabled: false)
                menu.addItem(item)
            }
        case .failed:
            let retryItem = NSMenuItem(
                title: localeStore.t("retry"),
                action: #selector(handleAction(_:)),
                keyEquivalent: ""
            )
            retryItem.target = self
            dynamicActionsByItemId[ObjectIdentifier(retryItem)] = onRetryLoadTags
            menu.addItem(retryItem)
            menu.addItem(.separator())
            for tag in tags {
                let item = makeTagMenuItem(tag: tag, isChecked: false, isEnabled: false)
                menu.addItem(item)
            }
        case let .loaded(linkedTagIds):
            for tag in tags {
                let item = makeTagMenuItem(
                    tag: tag,
                    isChecked: linkedTagIds.contains(tag.id),
                    isEnabled: true
                )
                dynamicActionsByItemId[ObjectIdentifier(item)] = { [onToggleTag] in
                    onToggleTag(tag.id)
                }
                menu.addItem(item)
            }
        }
    }

    private func makeTagMenuItem(
        tag: PasteTagViewModel,
        isChecked: Bool,
        isEnabled: Bool
    ) -> NSMenuItem {
        let item = NSMenuItem(
            title: tag.name,
            action: isEnabled ? #selector(handleAction(_:)) : nil,
            keyEquivalent: ""
        )
        item.target = isEnabled ? self : nil
        item.isEnabled = isEnabled
        item.state = isChecked ? .on : .off
        item.image = PasteCardRowView.tagMenuDotImage(forTagColor: tag.color)
        return item
    }
}

/// 1:1 native SwiftUI port of Kotlin `SidePasteItemView` + `SidePasteLayoutView` +
/// `SidePasteTitleView` + `SidePreviewView` + `Top9IndexView` + `DesktopPasteMenuService`.
public struct PasteCardRowView: View {
    public let card: PasteCardViewModel
    public let index: Int
    public let metrics: SearchWindowMetrics
    public let isSelected: Bool
    public let showTop9: Bool
    public let relativeTime: String
    public let syncProgress: Float?
    public let tags: [PasteTagViewModel]
    public let pasteTagsState: PasteTagsLoadState
    public let connectedDevices: [ConnectedDeviceViewModel]
    public let pluginMenuItems: [PluginContributedMenuItem]
    public let isEditingTitle: Bool
    public let isSearchWindowVisible: Bool
    private let localeStore: LocaleStore
    private let tagsProvider: (() -> [PasteTagViewModel])?
    private let pasteTagsStateProvider: (() -> PasteTagsLoadState)?
    private let connectedDevicesProvider: (() -> [ConnectedDeviceViewModel])?
    private let pluginMenuItemsProvider: (() -> [PluginContributedMenuItem])?
    private let onRequestLoadTags: (() -> Void)?
    private let onObservePasteTagsChange: ((@escaping @MainActor (PasteTagsLoadState) -> Void) -> (() -> Void))?
    public let onSelect: () -> Void
    public let onSelectWithShift: ((Bool) -> Void)?
    public let onDoubleTap: () -> Void
    public let onCopy: () -> Void
    public let onCut: () -> Void
    public let onPaste: (PasteWriteMode) -> Void
    public let onOpen: () -> Void
    public let onEdit: (() -> Void)?
    public let onOpenDetail: () -> Void
    public let onBeginTitleEdit: () -> Void
    public let onEndTitleEdit: () -> Void
    public let onCommitTitle: (String, @escaping @MainActor (Bool) -> Void) -> Void
    public let onExtractText: () -> Void
    public let onRunPlugin: (String, String?) -> Void
    public let onToggleTag: (Int64) -> Void
    public let onRetryLoadTags: () -> Void
    public let onSyncToDevice: (ConnectedDeviceViewModel) -> Void
    public let onLoadDetailForDragAsync: (@escaping @Sendable (PasteDetailViewModel?) -> Void) -> Void
    public let onDelete: () -> Void

    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.displayScale) private var displayScale
    @Environment(\.layoutDirection) private var layoutDirection
    @Environment(\.crossPasteTheme) private var theme
    @State private var extractedHeaderArgb: Int32?
    @State private var editedTitleText: String = ""
    @State private var titleCommitter = TitleEditCommitter()
    /// Lightweight cache-refresh token for rich-text previews so off-screen `LazyHStack` cards
    /// never pin evicted `AttributedString` payloads. Video file cards retain their resolved
    /// thumbnail while visible (releasing it on disappear) so `NSCache` eviction across multiple
    /// visible video cards never causes placeholder flicker or repeated regeneration.
    @State private var richPreviewRevision: UInt64 = 0
    @State private var videoThumbnailEntry: (path: String, value: NSImage)?
    @State private var imageMetadataEntry: (path: String, value: ImageFileMetadata)?
    @State private var fileMetadataEntry: (key: String, value: FileCardMetadata)?
    @State private var cachedMultiFileURLs: [URL] = []
    @State private var detailRequestTracker = CardDetailRequestTracker()
    @State private var thumbnailSnapshotBox = SnapshotImageBox()
    @State private var titleFrameBox = CardTitleFrameBox()

    @MainActor
    public init(
        card: PasteCardViewModel,
        index: Int,
        metrics: SearchWindowMetrics,
        isSelected: Bool,
        showTop9: Bool,
        relativeTime: String,
        syncProgress: Float? = nil,
        tags: [PasteTagViewModel] = [],
        pasteTagsState: PasteTagsLoadState = .loaded([]),
        connectedDevices: [ConnectedDeviceViewModel] = [],
        pluginMenuItems: [PluginContributedMenuItem] = [],
        isEditingTitle: Bool = false,
        isSearchWindowVisible: Bool = true,
        localeStore: LocaleStore? = nil,
        tagsProvider: (() -> [PasteTagViewModel])? = nil,
        pasteTagsStateProvider: (() -> PasteTagsLoadState)? = nil,
        connectedDevicesProvider: (() -> [ConnectedDeviceViewModel])? = nil,
        pluginMenuItemsProvider: (() -> [PluginContributedMenuItem])? = nil,
        onRequestLoadTags: (() -> Void)? = nil,
        onObservePasteTagsChange: ((@escaping @MainActor (PasteTagsLoadState) -> Void) -> (() -> Void))? = nil,
        onSelect: @escaping () -> Void = {},
        onSelectWithShift: ((Bool) -> Void)? = nil,
        onDoubleTap: @escaping () -> Void,
        onCopy: @escaping () -> Void,
        onCut: @escaping () -> Void = {},
        onPaste: @escaping (PasteWriteMode) -> Void,
        onOpen: @escaping () -> Void = {},
        onEdit: (() -> Void)? = nil,
        onOpenDetail: @escaping () -> Void,
        onBeginTitleEdit: @escaping () -> Void = {},
        onEndTitleEdit: @escaping () -> Void = {},
        onCommitTitle: @escaping (String, @escaping @MainActor (Bool) -> Void) -> Void = { _, done in
            Task { @MainActor in done(false) }
        },
        onExtractText: @escaping () -> Void = {},
        onRunPlugin: @escaping (String, String?) -> Void = { _, _ in },
        onToggleTag: @escaping (Int64) -> Void,
        onRetryLoadTags: @escaping () -> Void = {},
        onSyncToDevice: @escaping (ConnectedDeviceViewModel) -> Void = { _ in },
        onLoadDetailForDragAsync: @escaping (@escaping @Sendable (PasteDetailViewModel?) -> Void) -> Void = { done in done(nil) },
        onDelete: @escaping () -> Void
    ) {
        self.card = card
        self.index = index
        self.metrics = metrics
        self.isSelected = isSelected
        self.showTop9 = showTop9
        self.relativeTime = relativeTime
        self.syncProgress = syncProgress
        self.tags = tags
        self.pasteTagsState = pasteTagsState
        self.connectedDevices = connectedDevices
        self.pluginMenuItems = pluginMenuItems
        self.isEditingTitle = isEditingTitle
        self.isSearchWindowVisible = isSearchWindowVisible
        self.localeStore = localeStore ?? LocaleStore()
        self.tagsProvider = tagsProvider
        self.pasteTagsStateProvider = pasteTagsStateProvider
        self.connectedDevicesProvider = connectedDevicesProvider
        self.pluginMenuItemsProvider = pluginMenuItemsProvider
        self.onRequestLoadTags = onRequestLoadTags
        self.onObservePasteTagsChange = onObservePasteTagsChange
        self.onSelect = onSelect
        self.onSelectWithShift = onSelectWithShift
        self.onDoubleTap = onDoubleTap
        self.onCopy = onCopy
        self.onCut = onCut
        self.onPaste = onPaste
        self.onOpen = onOpen
        self.onEdit = onEdit
        self.onOpenDetail = onOpenDetail
        self.onBeginTitleEdit = onBeginTitleEdit
        self.onEndTitleEdit = onEndTitleEdit
        self.onCommitTitle = onCommitTitle
        self.onExtractText = onExtractText
        self.onRunPlugin = onRunPlugin
        self.onToggleTag = onToggleTag
        self.onRetryLoadTags = onRetryLoadTags
        self.onSyncToDevice = onSyncToDevice
        self.onLoadDetailForDragAsync = onLoadDetailForDragAsync
        self.onDelete = onDelete
    }

    private var displayTitle: String {
        card.title ?? localeStore.pasteKindTitle(for: card.kind)
    }

    private var boundedDisplayTitle: String {
        DisplayTextBounds.boundedLabel(displayTitle)
    }

    private var richPreviewCacheKey: String? {
        guard card.kind == .html || card.kind == .rtf else { return nil }
        let resolvedColors = CardColorAccessibility.resolveRichTextColors(
            richBackgroundArgb: card.richBackgroundArgb,
            theme: theme
        )
        let defaultTextColorArgb = Int32(bitPattern: resolvedColors.textArgb)
        return "\(card.id)-\(card.sizeBytes)-\(defaultTextColorArgb)-\(theme.isDark ? "d" : "l")-\(theme.fontFamily ?? "")"
    }

    private var resolvedRichPreview: AttributedString? {
        let _ = richPreviewRevision
        guard let key = richPreviewCacheKey else { return nil }
        return RichTextPreviewCache.shared.cachedAttributedString(key: key)
    }

    private var resolvedImageMetadata: ImageFileMetadata? {
        guard card.kind == .image, let path = card.thumbnailPath else { return nil }
        if let cached = ImageMetadataCache.shared.cachedMetadata(forPath: path) {
            return cached
        }
        return imageMetadataEntry?.path == path ? imageMetadataEntry?.value : nil
    }

    private var resolvedImageIsAnimated: Bool {
        resolvedImageMetadata?.isAnimated ?? false
    }

    private var resolvedFileMetadata: FileCardMetadata? {
        guard card.kind == .file, (card.fileCount ?? 1) <= 1, let path = card.primaryFilePath else {
            return nil
        }
        if let cached = FileCardMetadataCache.shared.cachedMetadata(forCardId: card.id, path: path) {
            return cached
        }
        let expectedKey = FileCardMetadataCache.cacheKey(cardId: card.id, path: path)
        return fileMetadataEntry?.key == expectedKey ? fileMetadataEntry?.value : nil
    }

    private var singleVideoFilePath: String? {
        guard card.kind == .file,
              (card.fileCount ?? 1) == 1,
              let path = card.primaryFilePath,
              VideoThumbnailCache.isVideoFile(path: path),
              resolvedFileMetadata?.isDirectory != true
        else {
            return nil
        }
        return path
    }

    private var resolvedVideoThumbnail: NSImage? {
        guard let path = singleVideoFilePath else { return nil }
        if let cached = VideoThumbnailCache.shared.cachedThumbnail(forPath: path) {
            return cached
        }
        return videoThumbnailEntry?.path == path ? videoThumbnailEntry?.value : nil
    }

    private struct CardAsyncLoadKey: Equatable {
        let cardId: Int64
        let kind: PasteKind
        let fileCount: UInt32?
        let sourceIconPath: String?
        let sizeBytes: Int64
        let richHtmlCount: Int
        let richRtfCount: Int
        let richBackgroundArgb: Int32?
        let isDark: Bool
        let fontFamily: String?
        let thumbnailPath: String?
        let primaryFilePath: String?
        let singleVideoPath: String?
        let videoTargetPx: Int
    }

    private var asyncLoadKey: CardAsyncLoadKey {
        let resolvedVideoPath = singleVideoFilePath
        return CardAsyncLoadKey(
            cardId: card.id,
            kind: card.kind,
            fileCount: card.fileCount,
            sourceIconPath: card.sourceIconPath,
            sizeBytes: card.sizeBytes,
            richHtmlCount: card.richPreviewHtml?.count ?? 0,
            richRtfCount: card.richPreviewRtf?.count ?? 0,
            richBackgroundArgb: card.richBackgroundArgb,
            isDark: theme.isDark,
            fontFamily: theme.fontFamily,
            thumbnailPath: card.thumbnailPath,
            primaryFilePath: card.primaryFilePath,
            singleVideoPath: resolvedVideoPath,
            videoTargetPx: resolvedVideoPath != nil
                ? Int((metrics.cardSize * max(displayScale, 1.0)).rounded())
                : 0
        )
    }

    /// Preloads multi-file / multi-image drag URLs immediately on card appearance (before any
    /// fast-scroll decode deferral) so grabbing a newly visible multi-item card right after a fling
    /// delivers every file URL instead of falling back to the primary item.
    @MainActor
    private func preloadMultiFileDragURLsIfNeeded() {
        if (card.kind == .file || card.kind == .image), (card.fileCount ?? 1) > 1 {
            let expectedCount = Int(card.fileCount ?? 1)
            let dragKey = "\(card.id)#\(expectedCount)"
            if detailRequestTracker.lastMultiFileDragKey != dragKey {
                detailRequestTracker.lastMultiFileDragKey = dragKey
                detailRequestTracker.inFlightMultiFileDragKey = dragKey
                detailRequestTracker.reappearedDuringInFlight = false
                detailRequestTracker.isMultiFileDragComplete = false
                let expectedCard = card
                onLoadDetailForDragAsync { detail in
                    let urls = CardDragProvider.fileURLs(for: expectedCard, detail: detail)
                    Task { @MainActor in
                        if detailRequestTracker.inFlightMultiFileDragKey == dragKey {
                            detailRequestTracker.inFlightMultiFileDragKey = nil
                        }
                        guard detailRequestTracker.lastMultiFileDragKey == dragKey else { return }
                        cachedMultiFileURLs = urls
                        let isComplete = urls.count >= expectedCount
                        detailRequestTracker.isMultiFileDragComplete = isComplete
                        let shouldRetryNow = !isComplete
                            && detailRequestTracker.isOnScreen
                            && detailRequestTracker.reappearedDuringInFlight
                        detailRequestTracker.reappearedDuringInFlight = false
                        if !isComplete && !detailRequestTracker.isOnScreen {
                            detailRequestTracker.lastMultiFileDragKey = nil
                        } else if shouldRetryNow {
                            detailRequestTracker.lastMultiFileDragKey = nil
                            preloadMultiFileDragURLsIfNeeded()
                        }
                    }
                }
            }
        } else {
            detailRequestTracker.lastMultiFileDragKey = nil
            detailRequestTracker.inFlightMultiFileDragKey = nil
            detailRequestTracker.reappearedDuringInFlight = false
            detailRequestTracker.isMultiFileDragComplete = false
            if !cachedMultiFileURLs.isEmpty {
                cachedMultiFileURLs = []
            }
        }
    }

    @MainActor
    private func coordinateCardAsyncLoads() {
        // 1) Source app icon dominant color
        if let iconPath = card.sourceIconPath {
            if let cached = IconColorExtractor.shared.cachedColorArgb(forPath: iconPath) {
                if cached == nil && extractedHeaderArgb != nil {
                    extractedHeaderArgb = nil
                }
            } else {
                if extractedHeaderArgb != nil {
                    extractedHeaderArgb = nil
                }
                let expectedPath = iconPath
                detailRequestTracker.track(
                    IconColorExtractor.shared.extractColorArgb(forPath: expectedPath) { argb in
                        guard card.sourceIconPath == expectedPath else { return }
                        extractedHeaderArgb = argb
                    }
                )
            }
        } else if extractedHeaderArgb != nil {
            extractedHeaderArgb = nil
        }

        // 3) Kind-specific metadata / preview loads (mutually exclusive by card kind)
        if card.kind != .rtf {
            detailRequestTracker.lastLargeRtfKey = nil
        }
        switch card.kind {
        case .html, .rtf:
            if imageMetadataEntry != nil { imageMetadataEntry = nil }
            if fileMetadataEntry != nil { fileMetadataEntry = nil }
            if videoThumbnailEntry != nil { videoThumbnailEntry = nil }

            let resolvedColors = CardColorAccessibility.resolveRichTextColors(
                richBackgroundArgb: card.richBackgroundArgb,
                theme: theme
            )
            let defaultTextColorArgb = Int32(bitPattern: resolvedColors.textArgb)
            let fontFamily = theme.fontFamily
            let key = "\(card.id)-\(card.sizeBytes)-\(defaultTextColorArgb)-\(theme.isDark ? "d" : "l")-\(fontFamily ?? "")"
            if RichTextPreviewCache.shared.cachedAttributedString(key: key) == nil {
                let expectedCardId = card.id
                if card.richPreviewHtml != nil || card.richPreviewRtf != nil {
                    detailRequestTracker.track(
                        RichTextPreviewCache.shared.loadAttributedString(
                            cacheKey: key,
                            html: card.richPreviewHtml,
                            rtf: card.richPreviewRtf,
                            fontSize: 14,
                            fontFamily: fontFamily,
                            defaultTextColorArgb: defaultTextColorArgb
                        ) { _ in
                            guard detailRequestTracker.isOnScreen,
                                  card.id == expectedCardId,
                                  richPreviewCacheKey == key,
                                  RichTextPreviewCache.shared.cachedAttributedString(key: key) != nil
                            else { return }
                            richPreviewRevision &+= 1
                        }
                    )
                } else if card.kind == .rtf {
                    // Large RTF (> 16 KiB omitted from lightweight HistorySnapshot): load on demand
                    // up to 2 MiB and truncate to a bounded preview snippet off the main thread.
                    if detailRequestTracker.lastLargeRtfKey != key {
                        detailRequestTracker.lastLargeRtfKey = key
                        onLoadDetailForDragAsync { detail in
                            guard let fullRtf = detail?.rtf,
                                  !fullRtf.isEmpty,
                                  fullRtf.utf8.count <= RtfPreviewTruncator.maxInputBytes
                            else {
                                return
                            }
                            Task { @MainActor in
                                guard detailRequestTracker.isOnScreen,
                                      card.id == expectedCardId,
                                      richPreviewCacheKey == key
                                else {
                                    return
                                }
                                detailRequestTracker.track(
                                    RichTextPreviewCache.shared.loadAttributedString(
                                        cacheKey: key,
                                        html: nil,
                                        rtf: fullRtf,
                                        fontSize: 14,
                                        fontFamily: fontFamily,
                                        defaultTextColorArgb: defaultTextColorArgb
                                    ) { _ in
                                        guard detailRequestTracker.isOnScreen,
                                              card.id == expectedCardId,
                                              richPreviewCacheKey == key,
                                              RichTextPreviewCache.shared.cachedAttributedString(key: key) != nil
                                        else { return }
                                        richPreviewRevision &+= 1
                                    }
                                )
                            }
                        }
                    }
                } else {
                    detailRequestTracker.lastLargeRtfKey = nil
                }
            } else {
                detailRequestTracker.lastLargeRtfKey = nil
            }

        case .image:
            if fileMetadataEntry != nil { fileMetadataEntry = nil }
            if videoThumbnailEntry != nil { videoThumbnailEntry = nil }

            if let path = card.thumbnailPath {
                if ImageMetadataCache.shared.cachedMetadata(forPath: path) == nil {
                    if imageMetadataEntry != nil {
                        imageMetadataEntry = nil
                    }
                    let expectedPath = path
                    detailRequestTracker.track(
                        ImageMetadataCache.shared.loadMetadata(forPath: expectedPath) { metadata in
                            guard detailRequestTracker.isOnScreen, card.thumbnailPath == expectedPath else { return }
                            imageMetadataEntry = metadata.map { (expectedPath, $0) }
                        }
                    )
                }
            } else if imageMetadataEntry != nil {
                imageMetadataEntry = nil
            }

        case .file:
            if imageMetadataEntry != nil { imageMetadataEntry = nil }

            if (card.fileCount ?? 1) <= 1, let path = card.primaryFilePath, !path.isEmpty {
                if FileCardMetadataCache.shared.cachedMetadata(forCardId: card.id, path: path) == nil {
                    if fileMetadataEntry != nil {
                        fileMetadataEntry = nil
                    }
                    let expectedCardId = card.id
                    let expectedPath = path
                    let expectedKey = FileCardMetadataCache.cacheKey(cardId: expectedCardId, path: expectedPath)
                    detailRequestTracker.track(
                        FileCardMetadataCache.shared.loadMetadata(forCardId: expectedCardId, path: expectedPath) { metadata in
                            guard detailRequestTracker.isOnScreen,
                                  card.id == expectedCardId && card.primaryFilePath == expectedPath
                            else { return }
                            fileMetadataEntry = metadata.map { (expectedKey, $0) }
                        }
                    )
                }
            } else if fileMetadataEntry != nil {
                fileMetadataEntry = nil
            }

            if let videoPath = singleVideoFilePath {
                loadVideoThumbnailIfNeeded(forPath: videoPath)
            } else if videoThumbnailEntry != nil {
                videoThumbnailEntry = nil
            }

        case .text, .color, .url, .unknown:
            if imageMetadataEntry != nil { imageMetadataEntry = nil }
            if fileMetadataEntry != nil { fileMetadataEntry = nil }
            if videoThumbnailEntry != nil { videoThumbnailEntry = nil }
        }
    }

    @MainActor
    private func loadVideoThumbnailIfNeeded(forPath videoPath: String) {
        if let cached = VideoThumbnailCache.shared.cachedThumbnail(forPath: videoPath) {
            if videoThumbnailEntry?.path != videoPath {
                videoThumbnailEntry = (videoPath, cached)
            }
            return
        }
        if videoThumbnailEntry?.path == videoPath {
            return
        }
        let expectedPath = videoPath
        let maxPx = max(metrics.cardSize * max(displayScale, 1.0), 400)
        detailRequestTracker.track(
            VideoThumbnailCache.shared.loadThumbnail(path: expectedPath, maxPixelSize: maxPx) { image in
                guard detailRequestTracker.isOnScreen,
                      singleVideoFilePath == expectedPath
                else { return }
                videoThumbnailEntry = image.map { (expectedPath, $0) }
            }
        )
    }

    public var body: some View {
        let shape = RoundedRectangle(cornerRadius: SearchWindowMetrics.cardCornerRadius, style: .continuous)
        let currentRichPreview = resolvedRichPreview
        let currentVideoThumb = resolvedVideoThumbnail
        let currentImageMeta = resolvedImageMetadata
        let currentFileMeta = resolvedFileMetadata
        let titleHitConfig: CardTitleHitConfig? = card.isLoading ? nil : CardTitleHitConfig(
            titleText: displayTitle,
            titleHeight: metrics.cardTitleHeight,
            titleFontSize: metrics.cardTitleFontSize,
            fontFamily: theme.fontFamily,
            hasSubtitle: !relativeTime.isEmpty,
            isRightToLeft: layoutDirection == .rightToLeft
        )

        ZStack(alignment: .bottomLeading) {
            CardHoverChromeShell(
                cardSize: metrics.cardSize,
                isSelected: isSelected,
                pasteBackground: theme.pasteBackground,
                importantColor: theme.importantColor,
                outlineColor: theme.outline,
                lightBorderColor: theme.lightBorderColor
            ) {
                CardInteractionOverlay(
                    isSelected: isSelected,
                    isEditingTitle: isEditingTitle,
                    titleHitConfig: titleHitConfig,
                    titleFrameBox: titleFrameBox,
                    onSelect: onSelect,
                    onSelectWithShift: onSelectWithShift,
                    onDoubleTap: card.isLoading ? {} : onDoubleTap,
                    onTitleTap: card.isLoading ? nil : {
                        titleCommitter.reset()
                        editedTitleText = displayTitle
                        onBeginTitleEdit()
                    },
                    makeDraggingItems: { location in
                        guard !card.isLoading else { return [] }
                        let cardFrame = NSRect(x: 0, y: 0, width: metrics.cardSize, height: metrics.cardSize)
                        let snapshot = renderDragSnapshotImage(
                            colorScheme: colorScheme,
                            displayScale: displayScale,
                            fontFamily: theme.fontFamily,
                            extractedHeaderArgb: extractedHeaderArgb,
                            richAttributedPreview: resolvedRichPreview,
                            videoThumbnail: resolvedVideoThumbnail,
                            loadedThumbnail: thumbnailSnapshotBox.image(forPath: card.thumbnailPath),
                            isAnimatedImage: resolvedImageIsAnimated,
                            imageMetadata: resolvedImageMetadata,
                            fileMetadata: resolvedFileMetadata,
                            fileIconPaths: resolvedFileIconPaths
                        )
                        return CardDragProvider.makeDraggingItems(
                            for: card,
                            cachedMultiFileURLs: cachedMultiFileURLs,
                            loadDetailAsync: onLoadDetailForDragAsync,
                            at: location,
                            dragImage: snapshot,
                            dragFrame: cardFrame
                        )
                    },
                    makeContextMenu: {
                        buildNativeContextMenu()
                    }
                )
                .frame(width: metrics.cardSize, height: metrics.cardSize)

                Group {
                    if card.isLoading {
                        PreSidePreviewView(
                            metrics: metrics,
                            progress: syncProgress,
                            forDragSnapshot: false
                        )
                        .allowsHitTesting(false)
                    } else {
                        VStack(spacing: 0) {
                            titleHeader(
                                isDark: colorScheme == .dark,
                                displayScale: displayScale,
                                headerArgbOverride: extractedHeaderArgb,
                                forDragSnapshot: false
                            )
                            .allowsHitTesting(isEditingTitle)
                            contentArea(
                                richPreview: currentRichPreview,
                                videoThumb: currentVideoThumb,
                                loadedThumbnail: nil,
                                animatedImage: resolvedImageIsAnimated,
                                imageMetadata: currentImageMeta,
                                fileMetadata: currentFileMeta,
                                fileIconPaths: resolvedFileIconPaths,
                                resolvedTheme: theme,
                                displayScale: displayScale,
                                forDragSnapshot: false
                            )
                            .allowsHitTesting(false)
                        }
                    }
                }
                .frame(width: metrics.cardSize, height: metrics.cardSize)
                .coordinateSpace(name: "PasteCardLocalSpace")
                .clipShape(shape)
            }

            if showTop9 && index < 9 {
                top9Badge(resolvedTheme: theme)
                    .allowsHitTesting(false)
            }
        }
        .frame(width: metrics.cardSize, height: metrics.cardSize)
        .task(id: asyncLoadKey) {
            let wasOffScreen = !detailRequestTracker.isOnScreen
            detailRequestTracker.isOnScreen = true
            detailRequestTracker.cancelActiveLoadTokens()
            if wasOffScreen, detailRequestTracker.inFlightMultiFileDragKey != nil {
                detailRequestTracker.reappearedDuringInFlight = true
            }
            preloadMultiFileDragURLsIfNeeded()
            coordinateCardAsyncLoads()
        }
        .onDisappear {
            // Mutate plain reference trackers for all cards (and release video thumbnail state
            // only on video file cards) so regular scrolling triggers zero AttributeGraph churn.
            detailRequestTracker.isOnScreen = false
            detailRequestTracker.cancelActiveLoadTokens()
            detailRequestTracker.lastLargeRtfKey = nil
            thumbnailSnapshotBox.clear()
            if videoThumbnailEntry != nil {
                videoThumbnailEntry = nil
            }
            if !detailRequestTracker.isMultiFileDragComplete
                && detailRequestTracker.inFlightMultiFileDragKey == nil
            {
                detailRequestTracker.lastMultiFileDragKey = nil
            }
        }
    }

    // MARK: - Lazy Native AppKit Context Menu (1:1 with DesktopPasteMenuService.kt)

    @MainActor
    private func buildNativeContextMenu() -> NSMenu {
        let menu = NSMenu()
        menu.autoenablesItems = false
        var actions: [ObjectIdentifier: () -> Void] = [:]

        func makeItem(title: String, action: @escaping () -> Void) -> NSMenuItem {
            let item = NSMenuItem(
                title: title,
                action: #selector(PasteCardNativeMenuController.handleAction(_:)),
                keyEquivalent: ""
            )
            actions[ObjectIdentifier(item)] = action
            return item
        }

        let resolvedTagsProvider = tagsProvider ?? { [tags] in tags }
        let resolvedPasteTagsStateProvider = pasteTagsStateProvider ?? { [pasteTagsState] in pasteTagsState }
        var tagsSubmenuRef: NSMenu?

        if card.isLoading {
            menu.addItem(makeItem(title: localeStore.t("copy"), action: onCopy))
            menu.addItem(.separator())
            menu.addItem(makeItem(title: localeStore.t("delete"), action: onDelete))
        } else {
            // Kick off on-demand tag membership lookup immediately on right-click so tags are
            // usually ready before the pointer enters the `Tags` submenu.
            if case .loading = resolvedPasteTagsStateProvider() {
                onRequestLoadTags?()
            }

            menu.addItem(makeItem(title: localeStore.t("paste")) { onPaste(.default) })
            if card.kind == .text || card.kind == .html || card.kind == .rtf {
                menu.addItem(makeItem(title: localeStore.t("paste_primary_type")) { onPaste(.primaryOnly) })
            }
            menu.addItem(makeItem(title: localeStore.t("copy"), action: onCopy))

            if (card.kind == .image || card.kind == .file) && !card.isRefFiles {
                menu.addItem(makeItem(title: localeStore.t("cut"), action: onCut))
            }

            switch card.kind {
            case .text, .html:
                menu.addItem(makeItem(title: localeStore.t("edit"), action: onEdit ?? onOpenDetail))
            case .image:
                menu.addItem(makeItem(title: localeStore.t("edit"), action: onOpen))
                menu.addItem(makeItem(title: localeStore.t("quick_preview"), action: onOpenDetail))
            case .color, .url, .rtf, .file:
                menu.addItem(makeItem(title: localeStore.t("open"), action: onOpen))
                menu.addItem(makeItem(title: localeStore.t("quick_preview"), action: onOpenDetail))
            case .unknown:
                menu.addItem(makeItem(title: localeStore.t("quick_preview"), action: onOpenDetail))
            }

            if MacOSOCREligibility.canExtractText(
                card: card,
                batchFilePaths: cachedMultiFileURLs.isEmpty ? nil : cachedMultiFileURLs.map(\.path)
            ) {
                menu.addItem(makeItem(title: localeStore.t("extract_text"), action: onExtractText))
            }

            let resolvedPluginItems = pluginMenuItemsProvider?() ?? pluginMenuItems
            for pluginItem in resolvedPluginItems {
                if pluginItem.actions.isEmpty {
                    menu.addItem(makeItem(title: pluginItem.label) {
                        onRunPlugin(pluginItem.directoryPath, nil)
                    })
                } else {
                    let parentItem = NSMenuItem(title: pluginItem.label, action: nil, keyEquivalent: "")
                    let sub = NSMenu(title: pluginItem.label)
                    sub.autoenablesItems = false
                    for action in pluginItem.actions {
                        sub.addItem(makeItem(title: action.label) {
                            onRunPlugin(pluginItem.directoryPath, action.id)
                        })
                    }
                    parentItem.submenu = sub
                    menu.addItem(parentItem)
                }
            }

            menu.addItem(.separator())

            let tagsItem = NSMenuItem(title: localeStore.t("tags"), action: nil, keyEquivalent: "")
            let tagsSubmenu = NSMenu(title: localeStore.t("tags"))
            tagsSubmenu.autoenablesItems = false
            tagsItem.submenu = tagsSubmenu
            menu.addItem(tagsItem)
            tagsSubmenuRef = tagsSubmenu

            if !card.isRemote {
                let syncItem = NSMenuItem(title: localeStore.t("sync_to"), action: nil, keyEquivalent: "")
                let syncSubmenu = NSMenu(title: localeStore.t("sync_to"))
                syncSubmenu.autoenablesItems = false
                let devices = connectedDevicesProvider?() ?? connectedDevices
                if devices.isEmpty {
                    let empty = NSMenuItem(title: localeStore.t("no_connected_devices"), action: nil, keyEquivalent: "")
                    empty.isEnabled = false
                    syncSubmenu.addItem(empty)
                } else {
                    for device in devices {
                        syncSubmenu.addItem(makeItem(title: device.displayName) {
                            onSyncToDevice(device)
                        })
                    }
                }
                syncItem.submenu = syncSubmenu
                menu.addItem(syncItem)
            }

            menu.addItem(.separator())
            menu.addItem(makeItem(title: localeStore.t("delete"), action: onDelete))
        }

        let controller = PasteCardNativeMenuController(
            actionsByItemId: actions,
            tagsMenu: tagsSubmenuRef,
            tagsProvider: resolvedTagsProvider,
            pasteTagsStateProvider: resolvedPasteTagsStateProvider,
            localeStore: localeStore,
            onToggleTag: onToggleTag,
            onRetryLoadTags: onRetryLoadTags,
            onRequestLoadTags: onRequestLoadTags,
            onObservePasteTagsChange: onObservePasteTagsChange
        )

        func bindTargets(in targetMenu: NSMenu) {
            for item in targetMenu.items {
                if item.action != nil {
                    item.target = controller
                }
                if let sub = item.submenu, sub !== tagsSubmenuRef {
                    bindTargets(in: sub)
                }
            }
        }
        bindTargets(in: menu)

        if let tagsSubmenuRef {
            tagsSubmenuRef.delegate = controller
            controller.rebuildTagsSubmenu(tagsSubmenuRef)
        }
        controller.attach(to: menu)
        return menu
    }

    /// Renders a non-template sRGB circular dot `NSImage` for a tag's ARGB color so macOS
    /// `NSMenuItem` preserves the tag's actual color instead of tinting an SF Symbol template black.
    @MainActor
    public static func tagMenuDotImage(
        forTagColor tagColor: Int64,
        canvasSize: CGFloat = 14,
        dotDiameter: CGFloat = 12,
        scale: CGFloat = 2
    ) -> NSImage {
        let argb = Int32(truncatingIfNeeded: tagColor)
        let cacheKey = TagMenuDotCacheKey(
            argb: argb,
            canvasSize: Int((canvasSize * 10).rounded()),
            dotDiameter: Int((dotDiameter * 10).rounded()),
            scale: Int((scale * 10).rounded())
        )
        if let cached = tagMenuDotCache[cacheKey] {
            return cached
        }

        let effectiveScale = max(scale, 1)
        let pixelSize = max(1, Int((canvasSize * effectiveScale).rounded()))
        let colorSpace = CGColorSpace(name: CGColorSpace.sRGB) ?? CGColorSpaceCreateDeviceRGB()
        let components = ColorFormatting.components(fromArgb: argb)
        let inset = max(0, (canvasSize - dotDiameter) / 2.0)

        let image: NSImage
        if let ctx = CGContext(
            data: nil,
            width: pixelSize,
            height: pixelSize,
            bitsPerComponent: 8,
            bytesPerRow: 0,
            space: colorSpace,
            bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
        ) {
            ctx.scaleBy(x: effectiveScale, y: effectiveScale)
            ctx.setAllowsAntialiasing(true)
            ctx.setShouldAntialias(true)
            let fillColor = NSColor(
                srgbRed: CGFloat(components.red),
                green: CGFloat(components.green),
                blue: CGFloat(components.blue),
                alpha: CGFloat(components.alpha)
            ).cgColor
            ctx.setFillColor(fillColor)
            ctx.fillEllipse(in: CGRect(x: inset, y: inset, width: dotDiameter, height: dotDiameter))
            if let cgImage = ctx.makeImage() {
                image = NSImage(cgImage: cgImage, size: NSSize(width: canvasSize, height: canvasSize))
            } else {
                image = NSImage(size: NSSize(width: canvasSize, height: canvasSize))
            }
        } else {
            image = NSImage(size: NSSize(width: canvasSize, height: canvasSize))
        }
        image.isTemplate = false
        tagMenuDotCache[cacheKey] = image
        return image
    }

    private struct TagMenuDotCacheKey: Hashable {
        let argb: Int32
        let canvasSize: Int
        let dotDiameter: Int
        let scale: Int
    }

    @MainActor
    private static var tagMenuDotCache: [TagMenuDotCacheKey: NSImage] = [:]

    // MARK: - Drag Snapshot Rendering (1:1 with Kotlin SidePasteItemView graphicsLayer)

    /// Pure SwiftUI representation of the clipboard card used by `ImageRenderer` to capture a
    /// crisp drag ghost image without AppKit `NSViewRepresentable` placeholders.
    private func dragSnapshotView(
        colorScheme targetColorScheme: ColorScheme,
        displayScale targetDisplayScale: CGFloat,
        fontFamily targetFontFamily: String?,
        extractedHeaderArgb headerArgbOverride: Int32?,
        richAttributedPreview richPreview: AttributedString?,
        videoThumbnail videoThumb: NSImage?,
        loadedThumbnail: NSImage?,
        isAnimatedImage animatedImage: Bool,
        imageMetadata snapshotImageMetadata: ImageFileMetadata?,
        fileMetadata snapshotFileMetadata: FileCardMetadata?,
        fileIconPaths snapshotFileIconPaths: [String]
    ) -> some View {
        let shape = RoundedRectangle(cornerRadius: SearchWindowMetrics.cardCornerRadius, style: .continuous)
        let resolvedTheme = CrossPasteTheme.resolve(isDark: targetColorScheme == .dark, fontFamily: targetFontFamily)
        let effectiveMetadata = snapshotImageMetadata
            ?? card.thumbnailPath.flatMap { ImageMetadataCache.shared.cachedMetadata(forPath: $0) }
        let effectiveFileMetadata = snapshotFileMetadata
            ?? card.primaryFilePath.flatMap { FileCardMetadataCache.shared.cachedMetadata(forCardId: card.id, path: $0) }
        let effectiveFileIconPaths = Self.fallbackFileIconPaths(for: card, preferred: snapshotFileIconPaths)
        return ZStack(alignment: .bottomLeading) {
            ZStack {
                shape
                    .fill(resolvedTheme.pasteBackground)

                Group {
                    if card.isLoading {
                        PreSidePreviewView(
                            metrics: metrics,
                            progress: syncProgress,
                            forDragSnapshot: true
                        )
                    } else {
                        VStack(spacing: 0) {
                            titleHeader(
                                isDark: targetColorScheme == .dark,
                                displayScale: targetDisplayScale,
                                headerArgbOverride: headerArgbOverride,
                                forDragSnapshot: true
                            )
                            contentArea(
                                richPreview: richPreview,
                                videoThumb: videoThumb,
                                loadedThumbnail: loadedThumbnail,
                                animatedImage: animatedImage,
                                imageMetadata: effectiveMetadata,
                                fileMetadata: effectiveFileMetadata,
                                fileIconPaths: effectiveFileIconPaths,
                                resolvedTheme: resolvedTheme,
                                displayScale: targetDisplayScale,
                                forDragSnapshot: true
                            )
                        }
                    }
                }
                .frame(width: metrics.cardSize, height: metrics.cardSize)
                .coordinateSpace(name: "PasteCardLocalSpace")
                .clipShape(shape)

                shape
                    .strokeBorder(
                        resolvedTheme.lightBorderColor,
                        lineWidth: 0.5
                    )
            }
            .frame(width: metrics.cardSize, height: metrics.cardSize)

            if showTop9 && index < 9 {
                top9Badge(resolvedTheme: resolvedTheme)
            }
        }
        .frame(width: metrics.cardSize, height: metrics.cardSize)
        .clipShape(shape)
        .environment(\.crossPasteTheme, resolvedTheme)
        .environment(\.colorScheme, targetColorScheme)
        .environment(\.displayScale, targetDisplayScale)
    }

    /// Computes a target size matching `NSImageScaling.scaleProportionallyDown`: preserves native
    /// dimensions when the image fits inside `containerSize`, and scales down proportionally only
    /// when it exceeds the container.
    public static func proportionallyDownFittedSize(
        imageSize: NSSize,
        containerSize: NSSize
    ) -> CGSize {
        guard imageSize.width > 0, imageSize.height > 0,
              containerSize.width > 0, containerSize.height > 0
        else {
            return .zero
        }
        let scale = min(1.0, containerSize.width / imageSize.width, containerSize.height / imageSize.height)
        return CGSize(width: imageSize.width * scale, height: imageSize.height * scale)
    }

    /// Renders the clipboard card view into a Retina-scaled `NSImage` for the native AppKit drag
    /// session, matching Kotlin `SidePasteItemView`'s recorded card layer drag decoration.
    @MainActor
    public func renderDragSnapshotImage(
        colorScheme targetColorScheme: ColorScheme,
        displayScale targetDisplayScale: CGFloat = 2.0,
        fontFamily targetFontFamily: String? = nil,
        extractedHeaderArgb headerArgbOverride: Int32? = nil,
        richAttributedPreview richPreview: AttributedString? = nil,
        videoThumbnail videoThumb: NSImage? = nil,
        loadedThumbnail: NSImage? = nil,
        isAnimatedImage animatedImage: Bool = false,
        imageMetadata snapshotImageMetadata: ImageFileMetadata? = nil,
        fileMetadata snapshotFileMetadata: FileCardMetadata? = nil,
        fileIconPaths snapshotFileIconPaths: [String] = []
    ) -> NSImage? {
        let size = NSSize(width: metrics.cardSize, height: metrics.cardSize)
        guard size.width > 0, size.height > 0 else {
            return nil
        }

        let effectiveScale = max(targetDisplayScale, 1.0)
        let appearance = NSAppearance(named: targetColorScheme == .dark ? .darkAqua : .aqua)
        var rendered: NSImage?
        let renderBlock = {
            let renderer = ImageRenderer(
                content: dragSnapshotView(
                    colorScheme: targetColorScheme,
                    displayScale: effectiveScale,
                    fontFamily: targetFontFamily,
                    extractedHeaderArgb: headerArgbOverride,
                    richAttributedPreview: richPreview,
                    videoThumbnail: videoThumb,
                    loadedThumbnail: loadedThumbnail,
                    isAnimatedImage: animatedImage,
                    imageMetadata: snapshotImageMetadata,
                    fileMetadata: snapshotFileMetadata,
                    fileIconPaths: snapshotFileIconPaths
                )
            )
            renderer.proposedSize = ProposedViewSize(width: size.width, height: size.height)
            renderer.scale = effectiveScale
            renderer.isOpaque = false
            if let cgImage = renderer.cgImage {
                rendered = NSImage(cgImage: cgImage, size: size)
            }
        }
        if let appearance {
            appearance.performAsCurrentDrawingAppearance(renderBlock)
        } else {
            renderBlock()
        }
        return rendered
    }

    // MARK: - Colored Title Header + Dynamic Icon Color + Inline Title Rename

    private func titleHeader(
        isDark: Bool,
        displayScale targetDisplayScale: CGFloat,
        headerArgbOverride: Int32?,
        forDragSnapshot: Bool
    ) -> some View {
        let cachedHeaderArgb: Int32? = card.sourceIconPath.flatMap {
            IconColorExtractor.shared.cachedColorArgb(forPath: $0) ?? nil
        }
        let bgArgb = cachedHeaderArgb ?? headerArgbOverride ?? SearchWindowMetrics.headerBackgroundArgb(for: card.kind, isDark: isDark)
        let fg = CardColorAccessibility.bestTextColor(forBackgroundArgb: bgArgb)
        let nsFg = CardColorAccessibility.bestNSColor(forBackgroundArgb: bgArgb)

        return HStack(spacing: 0) {
            VStack(alignment: .leading, spacing: metrics.cardTitleSpacing) {
                if isEditingTitle && !forDragSnapshot {
                    InlineTitleTextField(
                        text: $editedTitleText,
                        textColor: nsFg,
                        fontSize: metrics.cardTitleFontSize,
                        onCommit: {
                            titleCommitter.commit(
                                text: editedTitleText,
                                originalTitle: displayTitle,
                                updateName: onCommitTitle,
                                onRevert: {
                                    editedTitleText = displayTitle
                                    onEndTitleEdit()
                                },
                                onSaved: { _ in
                                    onEndTitleEdit()
                                },
                                onFailure: {
                                    // Keep edit mode unlocked so user can retry or press Esc.
                                }
                            )
                        },
                        onCancel: {
                            titleCommitter.reset()
                            editedTitleText = displayTitle
                            onEndTitleEdit()
                        }
                    )
                    .frame(height: metrics.cardTitleEditorHeight)
                } else if forDragSnapshot {
                    Text(boundedDisplayTitle)
                        .crossPasteFont(size: metrics.cardTitleFontSize, weight: .medium)
                        .foregroundStyle(fg)
                        .lineLimit(1)
                        .truncationMode(.tail)
                } else {
                    Text(boundedDisplayTitle)
                        .crossPasteFont(size: metrics.cardTitleFontSize, weight: .medium)
                        .foregroundStyle(fg)
                        .lineLimit(1)
                        .truncationMode(.tail)
                        .background(
                            GeometryReader { titleGeo in
                                let _ = {
                                    titleFrameBox.swiftUIFrameInCard = titleGeo.frame(in: .named("PasteCardLocalSpace"))
                                }()
                                Color.clear
                            }
                        )
                }

                if !relativeTime.isEmpty {
                    Text(relativeTime)
                        .crossPasteFont(size: metrics.cardTimeFontSize, weight: .light)
                        .foregroundStyle(fg)
                        .lineLimit(1)
                        .truncationMode(.tail)
                        .allowsHitTesting(false)
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .leading)

            sourceOrTypeIcon(isDark: isDark, displayScale: targetDisplayScale)
                .layoutPriority(1)
                .allowsHitTesting(false)
        }
        .padding(.leading, 16)
        .frame(width: metrics.cardSize, height: metrics.cardTitleHeight)
        .background(
            UnevenRoundedRectangle(
                topLeadingRadius: SearchWindowMetrics.cardCornerRadius,
                bottomLeadingRadius: 0,
                bottomTrailingRadius: 0,
                topTrailingRadius: SearchWindowMetrics.cardCornerRadius,
                style: .continuous
            )
            .fill(ColorFormatting.swiftUIColor(fromArgb: bgArgb))
            .allowsHitTesting(false)
        )
    }

    @ViewBuilder
    private func sourceOrTypeIcon(isDark: Bool, displayScale targetDisplayScale: CGFloat) -> some View {
        let sizePx = max(Int((metrics.cardTitleHeight * targetDisplayScale).rounded()), 1)
        let requestSizePx = SourceIconCropper.sideCardRequestSize(sizePx: sizePx)
        let maxIconWidth = metrics.cardSize * SearchWindowMetrics.maxSideIconWidthRatio
        if let iconPath = card.sourceIconPath {
            AsyncCachedImage(
                path: iconPath,
                maxPixelSize: requestSizePx,
                transform: .sideCardCrop,
                fixedHeight: metrics.cardTitleHeight,
                maxWidth: maxIconWidth,
                placeholder: {
                    defaultSideTypeIcon(isDark: isDark)
                },
                failure: {
                    defaultSideTypeIcon(isDark: isDark)
                }
            )
        } else {
            defaultSideTypeIcon(isDark: isDark)
        }
    }

    private func defaultSideTypeIcon(isDark: Bool) -> some View {
        let iconColors = SearchWindowMetrics.defaultTypeIconColors(for: card.kind, isDark: isDark)
        let iconBoxSize = min(SearchWindowMetrics.defaultSideIconSize, metrics.cardTitleHeight)
        return CrossPasteIconView(SearchWindowMetrics.icon(for: card.kind), size: iconBoxSize)
            .foregroundStyle(ColorFormatting.swiftUIColor(fromArgb: iconColors.foregroundArgb))
            .padding(.horizontal, SearchWindowMetrics.defaultSideIconHorizontalPadding)
            .frame(height: metrics.cardTitleHeight)
            .background(
                UnevenRoundedRectangle(
                    topLeadingRadius: SearchWindowMetrics.defaultSideIconCornerRadius,
                    bottomLeadingRadius: SearchWindowMetrics.defaultSideIconCornerRadius,
                    bottomTrailingRadius: 0,
                    topTrailingRadius: 0,
                    style: .continuous
                )
                .fill(ColorFormatting.swiftUIColor(fromArgb: iconColors.backgroundArgb))
            )
    }

    // MARK: - Content Area (7 types)

    @ViewBuilder
    private func contentArea(
        richPreview: AttributedString?,
        videoThumb: NSImage?,
        loadedThumbnail: NSImage?,
        animatedImage: Bool,
        imageMetadata: ImageFileMetadata?,
        fileMetadata: FileCardMetadata?,
        fileIconPaths: [String],
        resolvedTheme: CrossPasteTheme,
        displayScale targetDisplayScale: CGFloat,
        forDragSnapshot: Bool
    ) -> some View {
        switch card.kind {
        case .color:
            colorContent(resolvedTheme: resolvedTheme)
        case .image:
            imageContent(
                animatedImage: animatedImage,
                loadedThumbnail: loadedThumbnail,
                metadata: imageMetadata,
                resolvedTheme: resolvedTheme,
                displayScale: targetDisplayScale,
                forDragSnapshot: forDragSnapshot
            )
        case .url:
            urlContent(
                loadedThumbnail: loadedThumbnail,
                resolvedTheme: resolvedTheme,
                displayScale: targetDisplayScale,
                forDragSnapshot: forDragSnapshot
            )
        case .file:
            fileContent(
                videoThumb: videoThumb,
                fileMetadata: fileMetadata,
                fileIconPaths: fileIconPaths,
                resolvedTheme: resolvedTheme,
                forDragSnapshot: forDragSnapshot
            )
        case .html, .rtf:
            richTextContent(
                richPreview: richPreview,
                resolvedTheme: resolvedTheme
            )
        case .text, .unknown:
            textContent(resolvedTheme: resolvedTheme)
        }
    }

    /// 1:1 with `TextSidePreviewView.kt`: `12 pt` padding, `15..16 pt` auto-sized `pasteTextStyle`,
    /// `9` max lines with ellipsis, and `BottomGradient` character count.
    private func textContent(resolvedTheme: CrossPasteTheme) -> some View {
        ZStack(alignment: .bottom) {
            Text(card.preview)
                .font(resolvedTheme.font(size: 16, weight: .regular))
                .minimumScaleFactor(15.0 / 16.0)
                .lineSpacing(4)
                .foregroundStyle(resolvedTheme.onBackground)
                .lineLimit(9)
                .truncationMode(.tail)
                .multilineTextAlignment(.leading)
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
                .padding(CrossPasteUISize.small2X)

            if let charCount = card.charCount {
                BottomGradientView(
                    text: localeStore.t("character_count", ["count": "\(charCount)"]),
                    backgroundArgb: resolvedTheme.palette.ui.pasteBackground
                )
            }
        }
        .frame(width: metrics.cardSize, height: metrics.cardContentHeight)
        .background(resolvedTheme.pasteBackground)
    }

    /// Extra line spacing matching Kotlin `richTextPreviewTextStyle` (`14 pt`, `1.25.em` -> `+3.5 pt`),
    /// applied explicitly via SwiftUI `.lineSpacing(_:)` because SwiftUI `Text(AttributedString)`
    /// ignores AppKit `NSParagraphStyle.lineHeightMultiple`.
    public static let richTextPreviewLineSpacing: CGFloat = 3.5

    /// 1:1 with `RichTextSidePreviewView.kt`: composites translucent extracted HTML/RTF background
    /// over `theme.background`, picks theme-polarity-matched ink, and matches `BottomGradient` to it.
    private func richTextContent(
        richPreview: AttributedString?,
        resolvedTheme: CrossPasteTheme
    ) -> some View {
        let resolvedColors = CardColorAccessibility.resolveRichTextColors(
            richBackgroundArgb: card.richBackgroundArgb,
            theme: resolvedTheme
        )
        let bgColor = Color(argb: resolvedColors.backgroundArgb)
        let fallbackFg = Color(argb: resolvedColors.textArgb)

        return ZStack(alignment: .bottom) {
            Group {
                if let attributed = richPreview {
                    Text(attributed)
                        .lineSpacing(Self.richTextPreviewLineSpacing)
                        .lineLimit(9)
                        .truncationMode(.tail)
                        .multilineTextAlignment(.leading)
                        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
                        .padding(CrossPasteUISize.small2X)
                } else {
                    Text(card.preview)
                        .font(resolvedTheme.font(size: 14, weight: .regular))
                        .lineSpacing(Self.richTextPreviewLineSpacing)
                        .foregroundStyle(fallbackFg)
                        .lineLimit(9)
                        .truncationMode(.tail)
                        .multilineTextAlignment(.leading)
                        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
                        .padding(CrossPasteUISize.small2X)
                }
            }
            .background(bgColor)

            if let charCount = card.charCount {
                BottomGradientView(
                    text: localeStore.t("character_count", ["count": "\(charCount)"]),
                    backgroundArgb: resolvedColors.backgroundArgb
                )
            }
        }
        .frame(width: metrics.cardSize, height: metrics.cardContentHeight)
    }

    /// 1:1 with `ColorSidePreviewView.kt`: full-bleed color over `pasteBackground` with centered
    /// `headlineSmall` (`24 pt`) `#RRGGBBAA` hex string in WCAG contrast text color.
    private func colorContent(resolvedTheme: CrossPasteTheme) -> some View {
        let argb = card.colorArgb ?? Int32(bitPattern: 0xFF80_8080)
        let rawBits = UInt32(bitPattern: argb)
        let compositedBits = ((rawBits >> 24) & 0xFF) == 0xFF
            ? rawBits
            : TagChipPalette.compositeOver(
                foregroundArgb: rawBits,
                backgroundArgb: resolvedTheme.palette.ui.pasteBackground
            )
        let fg = CardColorAccessibility.bestTextColor(forBackgroundArgb: compositedBits)
        return ZStack {
            resolvedTheme.pasteBackground
            ColorFormatting.swiftUIColor(fromArgb: argb)
            Text(ColorFormatting.kotlinColorHexString(fromArgb: argb))
                .font(resolvedTheme.font(size: 24, weight: .regular))
                .foregroundStyle(fg)
        }
        .frame(width: metrics.cardSize, height: metrics.cardContentHeight)
    }

    /// 1:1 with `ImageSidePreviewView.kt`: `SmartImageDisplayStrategy`, `TransparentBackground`,
    /// static/animated frame preview, Material 3 `Badge`, and `FlowRow` format/resolution/size pills.
    private func imageContent(
        animatedImage: Bool,
        loadedThumbnail: NSImage?,
        metadata: ImageFileMetadata?,
        resolvedTheme: CrossPasteTheme,
        displayScale targetDisplayScale: CGFloat,
        forDragSnapshot: Bool
    ) -> some View {
        let contentSize = CGSize(width: metrics.cardSize, height: metrics.cardContentHeight)
        let strategy = SmartImageDisplayStrategy.default
        let effectivePixelWidth: Int? = metadata?.pixelWidth ?? card.imageWidth.map { Int($0) }
        let effectivePixelHeight: Int? = metadata?.pixelHeight ?? card.imageHeight.map { Int($0) }
        let sourcePixelSize: CGSize? = {
            if let w = effectivePixelWidth, let h = effectivePixelHeight, w > 0, h > 0 {
                return CGSize(width: CGFloat(w), height: CGFloat(h))
            }
            return nil
        }()
        let effectiveFileSizeBytes: Int64 = {
            if let size = metadata?.fileSizeBytes, size > 0 {
                return size
            }
            return card.sizeBytes
        }()
        let formatSourcePath = card.thumbnailPath ?? card.primaryFilePath ?? card.primaryFileName
        let fileFormat = formatSourcePath.map { ($0 as NSString).pathExtension }

        return ZStack {
            resolvedTheme.pasteBackground

            if let path = card.thumbnailPath {
                if forDragSnapshot {
                    let scale = max(targetDisplayScale, 1.0)
                    let targetPx = CGSize(width: contentSize.width * scale, height: contentSize.height * scale)
                    let decodeMaxPx = strategy.computeDecodeMaxPixelSize(
                        srcSize: sourcePixelSize,
                        targetSizePx: targetPx
                    )
                    let cropHeightPx: Int? = {
                        guard let src = sourcePixelSize, src.width > 0, src.height > 0 else { return nil }
                        let result = strategy.compute(srcSize: src, dstSize: contentSize)
                        guard result.contentScale == .fillWidth && result.alignment == .top else { return nil }
                        return max(1, Int(ceil(contentSize.height * scale)))
                    }()
                    let resolvedImage: NSImage? = loadedThumbnail
                        ?? ImageCache.shared.cachedImage(
                            forPath: path,
                            maxPixelSize: decodeMaxPx,
                            maxCropHeightPx: cropHeightPx
                        )
                        ?? ImageCache.shared.cachedImage(forPath: path, maxPixelSize: decodeMaxPx)
                        ?? (animatedImage ? AnimatedImageFrameDecoder(path: path, maxPixelSize: decodeMaxPx)?.decodeFrame(at: 0) : nil)
                    if let resolvedImage {
                        ZStack {
                            TransparentBackgroundView()
                            SmartScaledImageView(
                                image: resolvedImage,
                                sourcePixelSize: sourcePixelSize,
                                containerSize: contentSize,
                                strategy: strategy
                            )
                        }
                        .frame(width: contentSize.width, height: contentSize.height)
                        .clipped()
                    } else {
                        BrokenImagePlaceholderView(contentHeight: contentSize.height)
                    }
                } else if animatedImage {
                    AnimatedImageSidePreviewView(
                        path: path,
                        sourcePixelSize: sourcePixelSize,
                        containerSize: contentSize,
                        displayScale: targetDisplayScale,
                        isPlaying: isSearchWindowVisible,
                        strategy: strategy,
                        onFrameResolved: { frame in
                            thumbnailSnapshotBox.store(frame, forPath: path)
                        }
                    )
                } else {
                    StaticImageSidePreviewView(
                        path: path,
                        sourcePixelSize: sourcePixelSize,
                        containerSize: contentSize,
                        displayScale: targetDisplayScale,
                        strategy: strategy,
                        onImageResolved: { image in
                            thumbnailSnapshotBox.store(image, forPath: path)
                        }
                    )
                }
            } else {
                BrokenImagePlaceholderView(contentHeight: contentSize.height)
            }

            if let count = card.fileCount, count > 1 {
                VStack {
                    HStack {
                        Spacer()
                        ImageCountBadgeView(count: count)
                            .padding(.top, CrossPasteUISize.medium)
                            .padding(.trailing, CrossPasteUISize.medium)
                    }
                    Spacer()
                }
            }

            VStack {
                Spacer(minLength: 0)
                ImageInfoLabelsView(
                    externalFolderLabel: card.externalFolderName.map {
                        localeStore.t("in_folder", ["folder": $0])
                    },
                    fileFormat: fileFormat,
                    pixelWidth: effectivePixelWidth,
                    pixelHeight: effectivePixelHeight,
                    fileSizeBytes: effectiveFileSizeBytes
                )
            }
        }
        .frame(width: contentSize.width, height: contentSize.height)
        .clipped()
    }

    /// 1:1 with `UrlSidePreviewView.kt` + `UrlBottomSolid.kt`: OpenGraph thumbnail rendered with
    /// `SmartImageDisplayStrategy` above `60 pt` `topBackground` bottom solid bar with scheme-stripped
    /// 60% middle ellipsis and `PasteUrlIcon` fallback.
    private func urlContent(
        loadedThumbnail: NSImage?,
        resolvedTheme: CrossPasteTheme,
        displayScale targetDisplayScale: CGFloat,
        forDragSnapshot: Bool
    ) -> some View {
        let previewHeight = max(1, metrics.cardContentHeight - CrossPasteUISize.huge)
        let previewSize = CGSize(width: metrics.cardSize, height: previewHeight)

        return VStack(spacing: 0) {
            SmartUrlPreviewView(
                openGraphPath: card.thumbnailPath,
                containerSize: previewSize,
                displayScale: targetDisplayScale,
                strategy: .default,
                forDragSnapshot: forDragSnapshot,
                preloadedSnapshotImage: loadedThumbnail,
                onImageResolved: { image in
                    if let ogPath = card.thumbnailPath {
                        thumbnailSnapshotBox.store(image, forPath: ogPath)
                    }
                }
            )
            .background(resolvedTheme.pasteBackground)

            UrlBottomSolidView(
                title: card.urlTitle,
                url: card.urlRaw ?? card.preview,
                cardWidth: metrics.cardSize,
                maxLines: 2
            )
        }
        .frame(width: metrics.cardSize, height: metrics.cardContentHeight)
    }

    /// 1:1 with `FilesSidePreviewView.kt` + `VideoFilePreviewContent.kt` + `FileBottomSolid.kt`:
    /// single-video smart thumbnail + centered `60 pt` play overlay or `96 pt` stacked native file
    /// icons + Material 3 count badge + `60 pt` `topBackground` bottom bar with size/folder/multi-file list.
    private func fileContent(
        videoThumb: NSImage?,
        fileMetadata: FileCardMetadata?,
        fileIconPaths: [String],
        resolvedTheme: CrossPasteTheme,
        forDragSnapshot: Bool
    ) -> some View {
        let previewHeight = max(1, metrics.cardContentHeight - CrossPasteUISize.huge)
        let previewSize = CGSize(width: metrics.cardSize, height: previewHeight)
        let count = Int(card.fileCount ?? 1)
        let isSingleVideo: Bool = {
            guard count == 1,
                  let path = card.primaryFilePath,
                  VideoThumbnailCache.isVideoFile(path: path),
                  fileMetadata?.isDirectory != true
            else {
                return false
            }
            return true
        }()
        let displayInfo = FileCardDisplayInfo.resolve(
            fileCount: count,
            primaryFileName: card.primaryFileName,
            primaryFilePath: card.primaryFilePath,
            preview: card.preview,
            externalFolderName: card.externalFolderName,
            fallbackSizeBytes: card.sizeBytes,
            metadata: fileMetadata,
            folderLabel: localeStore.t("folder"),
            inFolderFormatter: { folder in
                localeStore.t("in_folder", ["folder": folder])
            }
        )

        return VStack(spacing: 0) {
            ZStack {
                resolvedTheme.pasteBackground

                if isSingleVideo, let videoPath = card.primaryFilePath {
                    VideoFilePreviewView(
                        videoPath: videoPath,
                        thumbnail: videoThumb,
                        containerSize: previewSize,
                        strategy: .default
                    )
                } else {
                    NativeMultiFileIconView(
                        filePaths: fileIconPaths,
                        fileCount: count,
                        size: CrossPasteUISize.massive,
                        forDragSnapshot: forDragSnapshot
                    )
                }

                if count > 1 {
                    VStack {
                        HStack {
                            Spacer()
                            ImageCountBadgeView(count: UInt32(count))
                                .padding(.top, CrossPasteUISize.medium)
                                .padding(.trailing, CrossPasteUISize.medium)
                        }
                        Spacer()
                    }
                }
            }
            .frame(width: previewSize.width, height: previewSize.height)
            .clipped()

            FileBottomSolidView(
                displayInfo: displayInfo,
                cardWidth: metrics.cardSize
            )
        }
        .frame(width: metrics.cardSize, height: metrics.cardContentHeight)
    }

    private var resolvedFileIconPaths: [String] {
        Self.fallbackFileIconPaths(for: card, preferred: cachedMultiFileURLs.map(\.path))
    }

    private static func fallbackFileIconPaths(for card: PasteCardViewModel, preferred: [String]) -> [String] {
        if !preferred.isEmpty {
            return preferred
        }
        if let primary = card.primaryFilePath, !primary.isEmpty {
            return [primary]
        }
        if let name = card.primaryFileName, !name.isEmpty {
            return [name]
        }
        return []
    }

    private func top9Badge(resolvedTheme: CrossPasteTheme) -> some View {
        Text("#\(index + 1)")
            .font(resolvedTheme.font(size: 12, weight: .medium))
            .foregroundStyle(resolvedTheme.onPrimary)
            .frame(minWidth: 20, minHeight: 16)
            .padding(.horizontal, 2)
            .background(resolvedTheme.importantColor)
            .clipShape(RoundedRectangle(cornerRadius: 2, style: .continuous))
            .padding(.leading, 16)
            .padding(.bottom, 8)
    }
}

/// Single async-cached native file icon layer that renders immediately from `FileIconCache` on hit
/// or displays a zero-I/O extension placeholder while resolving the exact file icon off the main thread.
private struct AsyncNativeFileIconImage: View {
    let path: String?
    let size: CGFloat
    let forDragSnapshot: Bool

    @State private var loadRevision: UInt64 = 0
    @State private var visibleIconBox = VisibleImageBox()

    var body: some View {
        let _ = loadRevision
        let taskKey = "\(path ?? "")#\(Int(size.rounded()))"
        ZStack {
            if forDragSnapshot {
                render(FileIconCache.shared.icon(forPath: path, pointSize: size))
            } else if let resolved = FileIconCache.shared.cachedIcon(forPath: path, pointSize: size)
                ?? visibleIconBox.image(forKey: taskKey)
            {
                let _ = visibleIconBox.storeIfVisible(resolved, forKey: taskKey)
                render(resolved)
            } else {
                let _ = visibleIconBox.clearImage()
                render(FileIconCache.shared.placeholderIcon(forPath: path, pointSize: size))
                    .task(id: taskKey) {
                        guard !visibleIconBox.isDisappeared else { return }
                        if let cached = FileIconCache.shared.cachedIcon(forPath: path, pointSize: size) {
                            visibleIconBox.storeIfVisible(cached, forKey: taskKey)
                            loadRevision &+= 1
                            return
                        }
                        let expectedPath = path
                        let expectedSize = size
                        if let icon = await FileIconCache.shared.loadIcon(forPath: expectedPath, pointSize: expectedSize),
                           !Task.isCancelled,
                           !visibleIconBox.isDisappeared,
                           path == expectedPath,
                           Int(size.rounded()) == Int(expectedSize.rounded())
                        {
                            visibleIconBox.storeIfVisible(icon, forKey: taskKey)
                            loadRevision &+= 1
                        }
                    }
            }
        }
        .onAppear {
            guard !forDragSnapshot else { return }
            let cached = FileIconCache.shared.cachedIcon(forPath: path, pointSize: size)
            visibleIconBox.markVisible(image: cached, forKey: taskKey)
        }
        .onDisappear {
            visibleIconBox.markDisappeared()
        }
    }

    private func render(_ icon: NSImage) -> some View {
        Image(nsImage: icon)
            .resizable()
            .interpolation(.high)
            .scaledToFit()
            .frame(width: size, height: size)
    }
}

/// Stacked macOS native file/folder/extension icons matching Kotlin `MultiFileIcon` geometry
/// (`maxVisibleFiles = 3`, `scaleStep = 0.07`, `offsetStepPercent = 0.09`, `+2°` per rear layer,
/// and center compensation) while rendering authentic `NSWorkspace` file icons.
struct NativeMultiFileIconView: View {
    let filePaths: [String]
    let fileCount: Int
    let size: CGFloat
    var forDragSnapshot: Bool = false

    private let maxVisibleFiles = 3
    private let scaleStep: CGFloat = 0.07
    private let offsetStepPercent: CGFloat = 0.09

    var body: some View {
        let total = max(filePaths.count, max(fileCount, 1))
        let visibleCount = min(total, maxVisibleFiles)
        let totalOffset = size * offsetStepPercent * CGFloat(max(visibleCount - 1, 0))

        ZStack {
            ForEach((0 ..< visibleCount).reversed(), id: \.self) { layerIndex in
                let isTop = layerIndex == 0
                let scale = 1.0 - CGFloat(layerIndex) * scaleStep
                let offsetX = size * offsetStepPercent * CGFloat(layerIndex)
                let offsetY = -(size * offsetStepPercent * CGFloat(layerIndex))
                let path = layerIndex < filePaths.count ? filePaths[layerIndex] : filePaths.first

                AsyncNativeFileIconImage(
                    path: path,
                    size: size,
                    forDragSnapshot: forDragSnapshot
                )
                    .scaleEffect(scale)
                    .rotationEffect(.degrees(isTop ? 0 : Double(layerIndex) * 2.0))
                    .shadow(
                        color: Color.black.opacity(isTop ? 0.22 : 0.10),
                        radius: isTop ? 4 : 2,
                        x: 0,
                        y: isTop ? 2 : 1
                    )
                    .offset(x: offsetX, y: offsetY)
                    .zIndex(Double(-layerIndex))
            }
        }
        .offset(x: -(totalOffset / 2), y: totalOffset / 2)
        .frame(width: size, height: size)
    }
}
