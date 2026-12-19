import AppKit
import CrossPasteFFI
import Foundation
import SwiftUI

// MARK: - BottomGradientView (1:1 with Kotlin BottomGradient.kt)

public struct BottomGradientView: View {
    public static let defaultTextArgb: UInt32 = 0x8A8A_8A8A

    public let text: String
    public let backgroundArgb: UInt32

    @Environment(\.crossPasteTheme) private var theme

    public init(text: String, backgroundArgb: UInt32) {
        self.text = text
        self.backgroundArgb = backgroundArgb
    }

    public static func resolvedTextColor(forBackgroundArgb backgroundArgb: UInt32) -> Color {
        Color(argb: CrossPasteFFI.resolveBottomGradientTextArgb(backgroundArgb: backgroundArgb))
    }

    public var body: some View {
        let bg = Color(argb: backgroundArgb)
        ZStack {
            LinearGradient(
                colors: [
                    bg.opacity(0.2),
                    bg.opacity(0.8),
                    bg.opacity(0.9),
                    bg,
                    bg,
                    bg,
                ],
                startPoint: .top,
                endPoint: .bottom
            )

            Text(text)
                .font(theme.font(size: 12, weight: .medium))
                .foregroundStyle(Self.resolvedTextColor(forBackgroundArgb: backgroundArgb))
                .lineLimit(1)
                .truncationMode(.tail)
                .padding(.horizontal, CrossPasteUISize.medium)
        }
        .frame(maxWidth: .infinity)
        .frame(height: CrossPasteUISize.xxxLarge)
    }
}

// MARK: - URL & File Bottom Solid Bars (1:1 with UrlBottomSolid.kt & FileBottomSolid.kt)

public struct UrlBottomSolidView: View {
    public let title: String?
    public let url: String
    public let cardWidth: CGFloat
    public let maxLines: Int

    @Environment(\.crossPasteTheme) private var theme

    public init(title: String?, url: String, cardWidth: CGFloat, maxLines: Int = 2) {
        self.title = title
        self.url = url
        self.cardWidth = cardWidth
        self.maxLines = maxLines
    }

    public var body: some View {
        let hasTitle = title.map { !$0.isEmpty } ?? false
        let displayMaxLines = max(1, hasTitle ? maxLines - 1 : maxLines)
        let availableWidth = max(1, cardWidth - CrossPasteUISize.tiny * 2)
        let urlNSFont = CrossPasteFontResolver.nsFont(familyName: theme.fontFamily, size: 12, weight: .regular)
        let formattedUrl = UrlMiddleEllipsisFormatter.shared.format(
            url: url,
            maxLines: displayMaxLines,
            availableWidth: availableWidth,
            font: urlNSFont,
            ellipsisPosition: 0.6
        )

        VStack(alignment: .leading, spacing: CrossPasteUISize.tiny4X) {
            if let title, !title.isEmpty {
                Text(DisplayTextBounds.boundedLabel(title))
                    .font(theme.font(size: 14, weight: .bold))
                    .foregroundStyle(theme.onSurface)
                    .lineLimit(1)
                    .truncationMode(.tail)
            }

            Text(formattedUrl)
                .font(theme.font(size: 12, weight: .regular))
                .foregroundStyle(theme.onSurface.opacity(0.65))
                .lineLimit(displayMaxLines)
                .truncationMode(.tail)
                .multilineTextAlignment(.leading)
        }
        .padding(.horizontal, CrossPasteUISize.tiny)
        .frame(width: cardWidth, height: CrossPasteUISize.huge, alignment: .leading)
        .background(theme.topBackground)
    }
}

public struct FileBottomSolidView: View {
    public let displayInfo: FileCardDisplayInfo
    public let cardWidth: CGFloat

    @Environment(\.crossPasteTheme) private var theme

    public init(displayInfo: FileCardDisplayInfo, cardWidth: CGFloat) {
        self.displayInfo = displayInfo
        self.cardWidth = cardWidth
    }

    public var body: some View {
        let hasTitle = displayInfo.title.map { !$0.isEmpty } ?? false
        let subtitleMaxLines = hasTitle ? 1 : 2

        VStack(alignment: .leading, spacing: CrossPasteUISize.tiny4X) {
            if let title = displayInfo.title, !title.isEmpty {
                Text(DisplayTextBounds.boundedLabel(title))
                    .font(theme.font(size: 14, weight: .bold))
                    .foregroundStyle(theme.onSurface)
                    .lineLimit(1)
                    .truncationMode(.tail)
            }

            if !displayInfo.subtitle.isEmpty {
                Text(DisplayTextBounds.boundedLabel(displayInfo.subtitle))
                    .font(theme.font(size: 12, weight: .regular))
                    .foregroundStyle(theme.onSurface.opacity(0.65))
                    .lineLimit(subtitleMaxLines)
                    .truncationMode(.tail)
                    .multilineTextAlignment(.leading)
            }
        }
        .padding(CrossPasteUISize.tiny)
        .frame(width: cardWidth, height: CrossPasteUISize.huge, alignment: .leading)
        .background(theme.topBackground)
    }
}

// MARK: - URL Fallback Icon & Smart OpenGraph Preview (1:1 with PasteUrlIcon.kt + UrlSidePreviewView.kt)

/// 1:1 port of Kotlin `PasteUrlIcon(size = xxxxLarge)` fallback (`urlTypeIconData.IconContent()`):
/// `36 × 36` rounded-`10` container (`url` pastel bg + `18 pt` `.link` glyph) centered in `48 × 48`.
public struct UrlPreviewFallbackIconView: View {
    @Environment(\.crossPasteTheme) private var theme

    public init() {}

    public var body: some View {
        let urlColors = theme.palette.pasteTypeIcons.url
        let iconSize = CrossPasteUISize.large // 18 pt
        let badgeSize = iconSize * 2 // 36 pt
        ZStack {
            RoundedRectangle(cornerRadius: CrossPasteUISize.small3X, style: .continuous)
                .fill(Color(argb: urlColors.bgColor))
                .frame(width: badgeSize, height: badgeSize)
            CrossPasteIconView(.link, size: iconSize)
                .foregroundStyle(Color(argb: urlColors.color))
        }
        .frame(width: CrossPasteUISize.xxxxLarge, height: CrossPasteUISize.xxxxLarge)
    }
}

/// 1:1 port of Kotlin `UrlSidePreviewView.kt` OpenGraph preview box using `SmartImageDisplayStrategy`.
public struct SmartUrlPreviewView: View {
    public let openGraphPath: String?
    public let containerSize: CGSize
    public let displayScale: CGFloat
    public let strategy: SmartImageDisplayStrategy
    public let forDragSnapshot: Bool
    public let preloadedSnapshotImage: NSImage?
    public let onImageResolved: ((NSImage) -> Void)?

    /// Cache-backed refresh token paired with a non-observable `VisibleImageBox` so visible cards
    /// survive shared-cache eviction without re-decoding and off-screen cards release bitmaps in
    /// `.onDisappear` with zero SwiftUI `@State` mutations.
    @State private var loadRevision: UInt64 = 0
    @State private var visibleImageBox = VisibleImageBox()

    public init(
        openGraphPath: String?,
        containerSize: CGSize,
        displayScale: CGFloat,
        strategy: SmartImageDisplayStrategy = .default,
        forDragSnapshot: Bool = false,
        preloadedSnapshotImage: NSImage? = nil,
        onImageResolved: ((NSImage) -> Void)? = nil
    ) {
        self.openGraphPath = openGraphPath
        self.containerSize = containerSize
        self.displayScale = displayScale
        self.strategy = strategy
        self.forDragSnapshot = forDragSnapshot
        self.preloadedSnapshotImage = preloadedSnapshotImage
        self.onImageResolved = onImageResolved
    }

    private var decodeMaxPixelSize: Int {
        let scale = max(displayScale, 1.0)
        let targetPx = CGSize(width: containerSize.width * scale, height: containerSize.height * scale)
        // OpenGraph thumbnails match the wide ~1.9:1 preview container; decode at exact 1.0×
        // Retina container pixels instead of 1.5× (which allocates 2.25× pixels + CA texture).
        return strategy.computeDecodeMaxPixelSize(
            srcSize: nil,
            targetSizePx: targetPx,
            unknownSourceScale: 1.0,
            unknownSourceMinPx: 256.0
        )
    }

    @ViewBuilder
    private func renderSmartImage(_ image: NSImage) -> some View {
        SmartScaledImageView(
            image: image,
            sourcePixelSize: nil,
            containerSize: containerSize,
            strategy: strategy
        )
        .frame(width: containerSize.width, height: containerSize.height)
        .clipped()
    }

    public var body: some View {
        let _ = loadRevision
        ZStack {
            if let path = openGraphPath {
                let maxPx = decodeMaxPixelSize
                let taskKey = "\(path)#\(maxPx)"
                if forDragSnapshot {
                    if let resolved = preloadedSnapshotImage ?? ImageCache.shared.cachedImage(forPath: path, maxPixelSize: maxPx) {
                        renderSmartImage(resolved)
                    } else {
                        UrlPreviewFallbackIconView()
                    }
                } else if let resolved = ImageCache.shared.cachedImage(forPath: path, maxPixelSize: maxPx)
                    ?? visibleImageBox.image(forKey: taskKey)
                {
                    let _ = {
                        if visibleImageBox.isVisible {
                            visibleImageBox.storeIfVisible(resolved, forKey: taskKey)
                            onImageResolved?(resolved)
                        }
                    }()
                    renderSmartImage(resolved)
                } else {
                    let _ = visibleImageBox.clearImage()
                    UrlPreviewFallbackIconView()
                        .task(id: taskKey) {
                            guard !visibleImageBox.isDisappeared else { return }
                            if let cached = ImageCache.shared.cachedImage(forPath: path, maxPixelSize: maxPx) {
                                visibleImageBox.storeIfVisible(cached, forKey: taskKey)
                                if visibleImageBox.isVisible {
                                    onImageResolved?(cached)
                                }
                                loadRevision &+= 1
                                return
                            }
                            let expectedPath = path
                            let expectedPx = maxPx
                            let image = await ImageCache.shared.loadImage(
                                path: expectedPath,
                                maxPixelSize: expectedPx
                            )
                            guard !Task.isCancelled,
                                  !visibleImageBox.isDisappeared,
                                  openGraphPath == expectedPath,
                                  decodeMaxPixelSize == expectedPx
                            else {
                                return
                            }
                            if let image {
                                visibleImageBox.storeIfVisible(image, forKey: taskKey)
                                if visibleImageBox.isVisible {
                                    onImageResolved?(image)
                                }
                                loadRevision &+= 1
                            }
                        }
                }
            } else {
                let _ = visibleImageBox.clearImage()
                UrlPreviewFallbackIconView()
            }
        }
        .frame(width: containerSize.width, height: containerSize.height)
        .clipped()
        .onAppear {
            if !forDragSnapshot, let path = openGraphPath {
                let maxPx = decodeMaxPixelSize
                let taskKey = "\(path)#\(maxPx)"
                let cached = ImageCache.shared.cachedImage(forPath: path, maxPixelSize: maxPx)
                visibleImageBox.markVisible(image: cached, forKey: taskKey)
                if let cached {
                    onImageResolved?(cached)
                }
            } else {
                visibleImageBox.markVisible(image: nil, forKey: nil)
            }
        }
        .onDisappear {
            visibleImageBox.markDisappeared()
        }
    }
}

// MARK: - Video File Preview (1:1 with Kotlin VideoFilePreviewContent.kt)

/// 1:1 port of Kotlin `VideoFilePreviewContent.kt`:
/// - Renders the video thumbnail using `SmartImageDisplayStrategy` when available
/// - Falls back to `NativeMultiFileIconView` (`96 pt`, `AppUISize.massive`) while loading/missing
/// - Always centers a `60 pt` (`huge`) circular `black @ 0.5` play badge with a `48 pt` (`xxxxLarge`)
///   white `Play_arrow` glyph over both the thumbnail and the fallback icon.
public struct VideoFilePreviewView: View {
    public let videoPath: String
    public let thumbnail: NSImage?
    public let containerSize: CGSize
    public let strategy: SmartImageDisplayStrategy

    public init(
        videoPath: String,
        thumbnail: NSImage?,
        containerSize: CGSize,
        strategy: SmartImageDisplayStrategy = .default
    ) {
        self.videoPath = videoPath
        self.thumbnail = thumbnail
        self.containerSize = containerSize
        self.strategy = strategy
    }

    public var body: some View {
        ZStack {
            if let thumbnail {
                SmartScaledImageView(
                    image: thumbnail,
                    sourcePixelSize: nil,
                    containerSize: containerSize,
                    strategy: strategy
                )
            } else {
                NativeMultiFileIconView(
                    filePaths: [videoPath],
                    fileCount: 1,
                    size: CrossPasteUISize.massive
                )
            }

            ZStack {
                Circle()
                    .fill(Color.black.opacity(0.5))
                    .frame(width: CrossPasteUISize.huge, height: CrossPasteUISize.huge)
                CrossPasteIconView(.playArrow, size: CrossPasteUISize.xxxxLarge)
                    .foregroundStyle(Color.white)
            }
        }
        .frame(width: containerSize.width, height: containerSize.height)
        .clipped()
    }
}
