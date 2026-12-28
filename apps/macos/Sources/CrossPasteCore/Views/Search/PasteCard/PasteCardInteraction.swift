import AppKit
import CrossPasteFFI
import ObjectiveC
import SwiftUI

extension PasteCardRowView {
    // MARK: - Lazy Native AppKit Context Menu (1:1 with DesktopPasteMenuService.kt)

    @MainActor
    func buildNativeContextMenu() -> NSMenu {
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
                if card.cloudOriginalPending, let onDownloadOriginal {
                    let downloadItem = makeItem(
                        title: isDownloadingOriginal
                            ? localeStore.t("cloud_downloading_original")
                            : localeStore.t("cloud_download_original_full"),
                        action: onDownloadOriginal
                    )
                    downloadItem.isEnabled = !isDownloadingOriginal
                    menu.addItem(downloadItem)
                }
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
    func dragSnapshotView(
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

}
