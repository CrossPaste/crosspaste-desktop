import AppKit
import CrossPasteFFI
import ObjectiveC
import SwiftUI

/// Floating app-style solid squircle badge rendered in detail sheets when no recognized source
/// app icon is available (matching detail sheets' uncropped `32×32` source icon presentation).
public struct FallbackTypeBadgeView: View {
    public let kind: PasteKind
    public let isDark: Bool
    public let badgeSize: CGFloat
    public let cornerRadius: CGFloat
    public let glyphSize: CGFloat
    public let borderWidth: CGFloat

    public init(
        kind: PasteKind,
        isDark: Bool,
        badgeSize: CGFloat,
        cornerRadius: CGFloat,
        glyphSize: CGFloat,
        borderWidth: CGFloat = 0.75
    ) {
        self.kind = kind
        self.isDark = isDark
        self.badgeSize = badgeSize
        self.cornerRadius = cornerRadius
        self.glyphSize = glyphSize
        self.borderWidth = borderWidth
    }

    public var body: some View {
        let style = SearchWindowMetrics.fallbackCardHeaderStyle(for: kind, isDark: isDark)
        let shape = RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
        ZStack {
            shape
                .fill(
                    LinearGradient(
                        colors: [Color(argb: style.badgeBgTop), Color(argb: style.badgeBgBottom)],
                        startPoint: .topLeading,
                        endPoint: .bottomTrailing
                    )
                )
                .shadow(color: .black.opacity(isDark ? 0.30 : 0.16), radius: 3, y: 1.5)

            shape
                .strokeBorder(Color(argb: style.badgeBorder), lineWidth: borderWidth)

            CrossPasteIconView(SearchWindowMetrics.fallbackHeaderIcon(for: kind), size: glyphSize)
                .foregroundStyle(Color(argb: style.badgeIconColor))
        }
        .frame(width: badgeSize, height: badgeSize)
    }
}

/// Source-style full-height bleed-cropped squircle icon rendered flush against the trailing edge
/// of fallback clipboard card headers, matching `SideAppSourceIcon`'s `88:76` (`12%` top/bottom/
/// trailing crop) footprint across compact, default, and tall card heights.
public struct FallbackBleedHeaderIconView: View {
    public let kind: PasteKind
    public let isDark: Bool
    public let metrics: FallbackCardHeaderIconMetrics

    public init(
        kind: PasteKind,
        isDark: Bool,
        metrics: FallbackCardHeaderIconMetrics
    ) {
        self.kind = kind
        self.isDark = isDark
        self.metrics = metrics
    }

    public var body: some View {
        let style = SearchWindowMetrics.fallbackCardHeaderStyle(for: kind, isDark: isDark)
        let virtualSize = CGFloat(metrics.virtualSize)
        let leadingInset = CGFloat(metrics.leadingInset)
        let cornerRadius = CGFloat(metrics.cornerRadius)
        let shadowRadius = max(2.0, min(4.0, leadingInset * 0.65))
        let shape = RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)

        ZStack(alignment: .leading) {
            ZStack {
                shape
                    .fill(
                        LinearGradient(
                            colors: [Color(argb: style.badgeBgTop), Color(argb: style.badgeBgBottom)],
                            startPoint: .topLeading,
                            endPoint: .bottomTrailing
                        )
                    )
                    .overlay(
                        shape
                            .fill(
                                LinearGradient(
                                    colors: [Color.white.opacity(isDark ? 0.16 : 0.22), Color.clear],
                                    startPoint: .topLeading,
                                    endPoint: .center
                                )
                            )
                    )
                    .overlay(
                        shape.strokeBorder(Color(argb: style.badgeBorder), lineWidth: CGFloat(metrics.borderWidth))
                    )
                    .shadow(
                        color: .black.opacity(isDark ? 0.36 : 0.18),
                        radius: shadowRadius,
                        x: 0,
                        y: 1.0
                    )

                CrossPasteIconView(
                    SearchWindowMetrics.fallbackHeaderIcon(for: kind),
                    size: CGFloat(metrics.glyphSize)
                )
                .foregroundStyle(Color(argb: style.badgeIconColor))
                .padding(.trailing, CGFloat(metrics.glyphTrailingPadding))
            }
            .frame(width: virtualSize, height: virtualSize)
            .padding(.leading, leadingInset)
        }
        .frame(width: CGFloat(metrics.slotWidth), height: CGFloat(metrics.slotHeight), alignment: .leading)
        .clipped()
    }
}

extension PasteCardRowView {
    // MARK: - Colored Title Header + Dynamic Icon Color + Inline Title Rename

    func titleHeader(
        isDark: Bool,
        displayScale targetDisplayScale: CGFloat,
        headerArgbOverride: Int32?,
        forDragSnapshot: Bool
    ) -> some View {
        let cachedHeaderArgb: Int32? = card.sourceIconPath.flatMap {
            IconColorExtractor.shared.cachedColorArgb(forPath: $0) ?? nil
        }
        let sourceBgArgb: Int32? = card.sourceIconPath != nil ? (cachedHeaderArgb ?? headerArgbOverride) : nil
        let fallbackStyle = SearchWindowMetrics.fallbackCardHeaderStyle(for: card.kind, isDark: isDark)

        let titleColor: Color
        let subtitleColor: Color
        let editorNSColor: NSColor
        let titleWeight: Font.Weight
        let subtitleWeight: Font.Weight
        if let sourceBgArgb {
            let colors = SearchWindowMetrics.sourceCardHeaderTextColors(
                forBackgroundArgb: sourceBgArgb,
                preferredSubtitleAlpha: SearchWindowMetrics.sourceHeaderSubtitleAlpha
            )
            titleColor = Color(argb: colors.titleColor)
            subtitleColor = Color(argb: colors.subtitleColor)
            editorNSColor = NSColor(argb: colors.titleColor)
            titleWeight = .medium
            subtitleWeight = .light
        } else {
            titleColor = Color(argb: fallbackStyle.titleColor)
            subtitleColor = Color(argb: fallbackStyle.subtitleColor)
            editorNSColor = NSColor(argb: fallbackStyle.titleColor)
            titleWeight = .semibold
            subtitleWeight = .regular
        }

        let headerShape = UnevenRoundedRectangle(
            topLeadingRadius: SearchWindowMetrics.cardCornerRadius,
            bottomLeadingRadius: 0,
            bottomTrailingRadius: 0,
            topTrailingRadius: SearchWindowMetrics.cardCornerRadius,
            style: .continuous
        )

        return ZStack(alignment: .bottom) {
            HStack(spacing: sourceBgArgb == nil ? 8 : 0) {
                VStack(alignment: .leading, spacing: metrics.cardTitleSpacing) {
                    if isEditingTitle && !forDragSnapshot {
                        InlineTitleTextField(
                            text: $editedTitleText,
                            textColor: editorNSColor,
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
                            .crossPasteFont(size: metrics.cardTitleFontSize, weight: titleWeight)
                            .foregroundStyle(titleColor)
                            .lineLimit(1)
                            .truncationMode(.tail)
                    } else {
                        Text(boundedDisplayTitle)
                            .crossPasteFont(size: metrics.cardTitleFontSize, weight: titleWeight)
                            .foregroundStyle(titleColor)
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
                            .crossPasteFont(size: metrics.cardTimeFontSize, weight: subtitleWeight)
                            .foregroundStyle(subtitleColor)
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

            if sourceBgArgb == nil {
                Rectangle()
                    .fill(Color(argb: fallbackStyle.dividerColor))
                    .frame(height: SearchWindowMetrics.fallbackHeaderDividerHeight)
                    .allowsHitTesting(false)
            }
        }
        .frame(width: metrics.cardSize, height: metrics.cardTitleHeight)
        .background {
            Group {
                if let sourceBgArgb {
                    headerShape
                        .fill(ColorFormatting.swiftUIColor(fromArgb: sourceBgArgb))
                } else {
                    headerShape
                        .fill(
                            LinearGradient(
                                colors: [Color(argb: fallbackStyle.bgTop), Color(argb: fallbackStyle.bgBottom)],
                                startPoint: .top,
                                endPoint: .bottom
                            )
                        )
                }
            }
            .allowsHitTesting(false)
        }
        .clipShape(headerShape)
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
        let iconMetrics = SearchWindowMetrics.fallbackHeaderIconMetrics(forTitleHeight: metrics.cardTitleHeight)
        return FallbackBleedHeaderIconView(
            kind: card.kind,
            isDark: isDark,
            metrics: iconMetrics
        )
    }

    // MARK: - Content Area (7 types)

    @ViewBuilder
    func contentArea(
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
                    let decodeRequest = strategy.resolveStaticDecodeRequest(
                        sourcePixelSize: sourcePixelSize,
                        containerSize: contentSize,
                        displayScale: targetDisplayScale
                    )
                    let decodeMaxPx = decodeRequest.maxPixelSize
                    let cropHeightPx = decodeRequest.maxCropHeightPx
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
                    externalFolderLabel: card.externalFolderName.flatMap { folder in
                        folder.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                            ? nil
                            : localeStore.t("in_folder", ["folder": folder])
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

    var resolvedFileIconPaths: [String] {
        Self.fallbackFileIconPaths(for: card, preferred: cachedMultiFileURLs.map(\.path))
    }

    static func fallbackFileIconPaths(for card: PasteCardViewModel, preferred: [String]) -> [String] {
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

    func top9Badge(resolvedTheme: CrossPasteTheme) -> some View {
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
