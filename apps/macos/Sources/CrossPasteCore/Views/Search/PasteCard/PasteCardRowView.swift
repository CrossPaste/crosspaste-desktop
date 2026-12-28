import AppKit
import CrossPasteFFI
import ObjectiveC
import SwiftUI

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
    public let isDownloadingOriginal: Bool
    public let tags: [PasteTagViewModel]
    public let pasteTagsState: PasteTagsLoadState
    public let connectedDevices: [ConnectedDeviceViewModel]
    public let pluginMenuItems: [PluginContributedMenuItem]
    public let isEditingTitle: Bool
    public let isSearchWindowVisible: Bool
    let localeStore: LocaleStore
    let tagsProvider: (() -> [PasteTagViewModel])?
    let pasteTagsStateProvider: (() -> PasteTagsLoadState)?
    let connectedDevicesProvider: (() -> [ConnectedDeviceViewModel])?
    let pluginMenuItemsProvider: (() -> [PluginContributedMenuItem])?
    let onRequestLoadTags: (() -> Void)?
    let onObservePasteTagsChange: ((@escaping @MainActor (PasteTagsLoadState) -> Void) -> (() -> Void))?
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
    public let onDownloadOriginal: (() -> Void)?
    public let onLoadDetailForDragAsync: (@escaping @Sendable (PasteDetailViewModel?) -> Void) -> Void
    public let onDelete: () -> Void

    @Environment(\.colorScheme) var colorScheme
    @Environment(\.displayScale) var displayScale
    @Environment(\.layoutDirection) var layoutDirection
    @Environment(\.crossPasteTheme) var theme
    @State var extractedHeaderArgb: Int32?
    @State var editedTitleText: String = ""
    @State var titleCommitter = TitleEditCommitter()
    /// Lightweight cache-refresh token for rich-text previews so off-screen `LazyHStack` cards
    /// never pin evicted `AttributedString` payloads. Video file cards retain their resolved
    /// thumbnail while visible (releasing it on disappear) so `NSCache` eviction across multiple
    /// visible video cards never causes placeholder flicker or repeated regeneration.
    @State var richPreviewRevision: UInt64 = 0
    @State var videoThumbnailEntry: (path: String, value: NSImage)?
    @State var imageMetadataEntry: (path: String, value: ImageFileMetadata)?
    @State var fileMetadataEntry: (key: String, value: FileCardMetadata)?
    @State var cachedMultiFileURLs: [URL] = []
    @State var detailRequestTracker = CardDetailRequestTracker()
    @State var thumbnailSnapshotBox = SnapshotImageBox()
    @State var titleFrameBox = CardTitleFrameBox()

    @MainActor
    public init(
        card: PasteCardViewModel,
        index: Int,
        metrics: SearchWindowMetrics,
        isSelected: Bool,
        showTop9: Bool,
        relativeTime: String,
        syncProgress: Float? = nil,
        isDownloadingOriginal: Bool = false,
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
        onDownloadOriginal: (() -> Void)? = nil,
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
        self.isDownloadingOriginal = isDownloadingOriginal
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
        self.onDownloadOriginal = onDownloadOriginal
        self.onLoadDetailForDragAsync = onLoadDetailForDragAsync
        self.onDelete = onDelete
    }

    var displayTitle: String {
        card.title ?? localeStore.pasteKindTitle(for: card.kind)
    }

    var boundedDisplayTitle: String {
        DisplayTextBounds.boundedLabel(displayTitle)
    }

    var richPreviewContentKey: String? {
        guard card.kind == .html || card.kind == .rtf else { return nil }
        return CrossPasteFFI.computeRichTextPreviewCacheKey(
            cardId: card.id,
            sizeBytes: card.sizeBytes,
            html: card.richPreviewHtml,
            rtf: card.richPreviewRtf
        )
    }

    var richPreviewCacheKey: String? {
        guard let contentKey = richPreviewContentKey else { return nil }
        let resolvedColors = CardColorAccessibility.resolveRichTextColors(
            richBackgroundArgb: card.richBackgroundArgb,
            theme: theme
        )
        let defaultTextColorArgb = Int32(bitPattern: resolvedColors.textArgb)
        return "\(contentKey)-\(defaultTextColorArgb)-\(theme.isDark ? "d" : "l")-\(theme.fontFamily ?? "")"
    }

    var resolvedRichPreview: AttributedString? {
        let _ = richPreviewRevision
        guard let key = richPreviewCacheKey else { return nil }
        return RichTextPreviewCache.shared.cachedAttributedString(key: key)
    }

    var resolvedImageMetadata: ImageFileMetadata? {
        guard card.kind == .image, let path = card.thumbnailPath else { return nil }
        if let cached = ImageMetadataCache.shared.cachedMetadata(forPath: path) {
            return cached
        }
        return imageMetadataEntry?.path == path ? imageMetadataEntry?.value : nil
    }

    var resolvedImageIsAnimated: Bool {
        resolvedImageMetadata?.isAnimated ?? false
    }

    var resolvedFileMetadata: FileCardMetadata? {
        guard card.kind == .file, (card.fileCount ?? 1) <= 1, let path = card.primaryFilePath else {
            return nil
        }
        if let cached = FileCardMetadataCache.shared.cachedMetadata(forCardId: card.id, path: path) {
            return cached
        }
        let expectedKey = FileCardMetadataCache.cacheKey(cardId: card.id, path: path)
        return fileMetadataEntry?.key == expectedKey ? fileMetadataEntry?.value : nil
    }

    var singleVideoFilePath: String? {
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

    var resolvedVideoThumbnail: NSImage? {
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
        let richPreviewContentKey: String?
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
            richPreviewContentKey: richPreviewContentKey,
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
    func preloadMultiFileDragURLsIfNeeded() {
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
    func coordinateCardAsyncLoads() {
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
            guard let key = richPreviewCacheKey else { break }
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
    func loadVideoThumbnailIfNeeded(forPath videoPath: String) {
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

                if !card.isLoading && card.kind == .image && card.cloudOriginalPending {
                    VStack {
                        HStack {
                            cloudOriginalDownloadPill
                                .padding(.top, metrics.cardTitleHeight + 8)
                                .padding(.leading, 8)
                            Spacer(minLength: 0)
                        }
                        Spacer(minLength: 0)
                    }
                    .frame(width: metrics.cardSize, height: metrics.cardSize)
                }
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

    @ViewBuilder
    private var cloudOriginalDownloadPill: some View {
        let activeProgress = syncProgress.map { Double(min(max($0, 0), 1)) }
        let busy = isDownloadingOriginal || activeProgress != nil
        Button {
            if !busy {
                onDownloadOriginal?()
            }
        } label: {
            HStack(spacing: 4) {
                if busy {
                    ProgressView()
                        .controlSize(.mini)
                        .tint(.white)
                    if let progress = activeProgress {
                        Text("\(Int((progress * 100).rounded()))%")
                            .font(theme.font(size: 11, weight: .semibold).monospacedDigit())
                            .foregroundStyle(Color.white)
                    } else {
                        Text(localeStore.t("cloud_downloading_original"))
                            .font(theme.font(size: 11, weight: .medium))
                            .foregroundStyle(Color.white)
                            .lineLimit(1)
                    }
                } else {
                    CrossPasteIconView(.download, size: 12)
                        .foregroundStyle(Color.white)
                    Text(localeStore.t("cloud_download_original"))
                        .font(theme.font(size: 11, weight: .medium))
                        .foregroundStyle(Color.white)
                        .lineLimit(1)
                }
            }
            .padding(.horizontal, 8)
            .padding(.vertical, 4)
            .background {
                ZStack(alignment: .leading) {
                    Capsule()
                        .fill(Color.black.opacity(0.68))
                    if let progress = activeProgress {
                        GeometryReader { geo in
                            Capsule()
                                .fill(theme.primary.opacity(0.85))
                                .frame(width: max(0, geo.size.width * CGFloat(progress)))
                        }
                    }
                }
            }
            .clipShape(Capsule())
        }
        .buttonStyle(.plain)
        .disabled(busy || onDownloadOriginal == nil)
        .help(
            busy
                ? localeStore.t("cloud_downloading_original")
                : localeStore.t("cloud_download_original_full")
        )
    }

}
