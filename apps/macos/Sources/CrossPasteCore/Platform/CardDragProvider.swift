import AppKit
import CrossPasteFFI
import Foundation
import UniformTypeIdentifiers

// MARK: - Card Drag & Drop Provider (Non-Blocking Full Content & Multi-File Support)

public enum CardDragProvider {
    /// Infers a concrete image UTType from the file extension (falling back to `.png`).
    public static func imageUTType(forPath path: String?) -> UTType {
        if let path {
            let ext = (path as NSString).pathExtension.lowercased()
            if !ext.isEmpty,
               let inferred = UTType(filenameExtension: ext),
               inferred.conforms(to: .image)
            {
                return inferred
            }
        }
        return .png
    }

    /// Resolves all existing file URLs from a full paste detail (or falls back to the card's primary path).
    public static func fileURLs(for card: PasteCardViewModel, detail: PasteDetailViewModel?) -> [URL] {
        if let detail, !detail.filePaths.isEmpty {
            let existing = detail.filePaths
                .filter { FileManager.default.fileExists(atPath: $0) }
                .map { URL(fileURLWithPath: $0) }
            if !existing.isEmpty {
                return existing
            }
        }
        if let fallback = card.primaryFilePath ?? card.thumbnailPath,
           FileManager.default.fileExists(atPath: fallback)
        {
            return [URL(fileURLWithPath: fallback)]
        }
        return []
    }

    /// Immediately returns an `NSItemProvider` without blocking the main thread; full non-truncated
    /// payloads are fetched asynchronously inside each representation loader via `loadDetailAsync`.
    public static func makeItemProvider(
        for card: PasteCardViewModel,
        loadDetailAsync: @escaping (@escaping @Sendable (PasteDetailViewModel?) -> Void) -> Void
    ) -> NSItemProvider {
        let provider = NSItemProvider()

        switch card.kind {
        case .image:
            // Register both the concrete image data UTType (e.g. public.png / public.jpeg)
            // and public.file-url asynchronously so drop targets requesting either image bytes
            // or a file reference receive the full image without blocking the main thread.
            let imageType = Self.imageUTType(forPath: card.thumbnailPath ?? card.primaryFilePath)
            provider.registerDataRepresentation(
                forTypeIdentifier: imageType.identifier,
                visibility: .all
            ) { completion in
                loadDetailAsync { detail in
                    let urls = fileURLs(for: card, detail: detail)
                    if let first = urls.first, let data = try? Data(contentsOf: first) {
                        completion(data, nil)
                    } else {
                        completion(nil, nil)
                    }
                }
                return nil
            }
            provider.registerDataRepresentation(
                forTypeIdentifier: UTType.fileURL.identifier,
                visibility: .all
            ) { completion in
                loadDetailAsync { detail in
                    let urls = fileURLs(for: card, detail: detail)
                    if let first = urls.first {
                        completion(first.dataRepresentation, nil)
                    } else {
                        completion(nil, nil)
                    }
                }
                return nil
            }
            return provider

        case .file:
            provider.registerDataRepresentation(
                forTypeIdentifier: UTType.fileURL.identifier,
                visibility: .all
            ) { completion in
                loadDetailAsync { detail in
                    let urls = fileURLs(for: card, detail: detail)
                    if let first = urls.first {
                        completion(first.dataRepresentation, nil)
                    } else {
                        completion(nil, nil)
                    }
                }
                return nil
            }
            return provider

        case .url:
            provider.registerDataRepresentation(
                forTypeIdentifier: UTType.url.identifier,
                visibility: .all
            ) { completion in
                loadDetailAsync { detail in
                    let raw = detail?.url ?? card.urlRaw ?? card.preview
                    completion(raw.data(using: .utf8), nil)
                }
                return nil
            }
            provider.registerDataRepresentation(
                forTypeIdentifier: UTType.utf8PlainText.identifier,
                visibility: .all
            ) { completion in
                loadDetailAsync { detail in
                    let raw = detail?.url ?? card.urlRaw ?? card.preview
                    completion(raw.data(using: .utf8), nil)
                }
                return nil
            }
            return provider

        case .color:
            let hex = card.colorArgb.map { ColorFormatting.kotlinColorHexString(fromArgb: $0) } ?? card.preview
            return NSItemProvider(object: hex as NSString)

        case .html:
            provider.registerDataRepresentation(
                forTypeIdentifier: UTType.html.identifier,
                visibility: .all
            ) { completion in
                loadDetailAsync { detail in
                    let html = detail?.html ?? detail?.fullText ?? card.preview
                    completion(html.data(using: .utf8), nil)
                }
                return nil
            }
            provider.registerDataRepresentation(
                forTypeIdentifier: UTType.utf8PlainText.identifier,
                visibility: .all
            ) { completion in
                loadDetailAsync { detail in
                    let fullText = detail?.fullText ?? card.preview
                    completion(fullText.data(using: .utf8), nil)
                }
                return nil
            }
            return provider

        case .rtf:
            provider.registerDataRepresentation(
                forTypeIdentifier: UTType.rtf.identifier,
                visibility: .all
            ) { completion in
                loadDetailAsync { detail in
                    let rtf = detail?.rtf ?? detail?.fullText ?? card.preview
                    completion(rtf.data(using: .utf8), nil)
                }
                return nil
            }
            provider.registerDataRepresentation(
                forTypeIdentifier: UTType.utf8PlainText.identifier,
                visibility: .all
            ) { completion in
                loadDetailAsync { detail in
                    let fullText = detail?.fullText ?? card.preview
                    completion(fullText.data(using: .utf8), nil)
                }
                return nil
            }
            return provider

        case .text, .unknown:
            provider.registerDataRepresentation(
                forTypeIdentifier: UTType.utf8PlainText.identifier,
                visibility: .all
            ) { completion in
                loadDetailAsync { detail in
                    let fullText = detail?.fullText ?? card.preview
                    completion(fullText.data(using: .utf8), nil)
                }
                return nil
            }
            return provider
        }
    }

    /// Creates native AppKit `NSDraggingItem` instances for all card kinds (including multi-file
    /// drags) without blocking the main thread on drag start. Full payloads are prefetched in the
    /// background at drag start and delivered via `NSPasteboardItemDataProvider` when dropped.
    ///
    /// When `dragImage` is provided (e.g., a rendered snapshot of the clipboard card view matching
    /// Kotlin `SidePasteItemView`), it is used as the drag ghost image positioned at `dragFrame`
    /// (defaulting to centered at `location`). For multi-file drags, the snapshot is attached to
    /// the primary item and secondary items carry no duplicate image so the ghost stays crisp.
    @MainActor
    public static func makeDraggingItems(
        for card: PasteCardViewModel,
        cachedMultiFileURLs: [URL],
        loadDetailAsync: @escaping (@escaping @Sendable (PasteDetailViewModel?) -> Void) -> Void,
        at location: NSPoint,
        detailTimeout: TimeInterval = 10.0,
        dragImage customDragImage: NSImage? = nil,
        dragFrame customDragFrame: NSRect? = nil
    ) -> [NSDraggingItem] {
        // Multi-file or multi-image: emit one NSDraggingItem per file URL.
        if (card.kind == .file || card.kind == .image), cachedMultiFileURLs.count > 1 {
            if let snapshot = customDragImage {
                let frame = customDragFrame ?? NSRect(
                    x: location.x - snapshot.size.width / 2,
                    y: location.y - snapshot.size.height / 2,
                    width: snapshot.size.width,
                    height: snapshot.size.height
                )
                return cachedMultiFileURLs.enumerated().map { idx, url in
                    let item = NSDraggingItem(pasteboardWriter: url as NSURL)
                    if idx == 0 {
                        item.setDraggingFrame(frame, contents: snapshot)
                    } else {
                        item.draggingFrame = frame
                        item.imageComponentsProvider = { [] }
                    }
                    return item
                }
            }
            let icon = NSWorkspace.shared.icon(forFile: cachedMultiFileURLs[0].path)
            icon.size = NSSize(width: 48, height: 48)
            return cachedMultiFileURLs.enumerated().map { idx, url in
                let item = NSDraggingItem(pasteboardWriter: url as NSURL)
                let frame = NSRect(
                    x: location.x - 24 + CGFloat(min(idx, 3) * 4),
                    y: location.y - 24 - CGFloat(min(idx, 3) * 4),
                    width: 48,
                    height: 48
                )
                item.setDraggingFrame(frame, contents: icon)
                return item
            }
        }

        let dragImage = customDragImage ?? dragPreviewImage(for: card)
        let frame = customDragFrame ?? NSRect(
            x: location.x - dragImage.size.width / 2,
            y: location.y - dragImage.size.height / 2,
            width: dragImage.size.width,
            height: dragImage.size.height
        )

        if card.kind == .file,
           let path = card.primaryFilePath,
           FileManager.default.fileExists(atPath: path)
        {
            let item = NSDraggingItem(pasteboardWriter: URL(fileURLWithPath: path) as NSURL)
            item.setDraggingFrame(frame, contents: dragImage)
            return [item]
        }

        let pasteboardItem = NSPasteboardItem()
        if card.kind == .color {
            let hex = card.colorArgb.map { ColorFormatting.kotlinColorHexString(fromArgb: $0) } ?? card.preview
            pasteboardItem.setString(hex, forType: .string)
        } else {
            let provider = LazyCardPasteboardProvider(
                card: card,
                loadDetailAsync: loadDetailAsync,
                detailTimeout: detailTimeout
            )
            let types = pasteboardTypes(for: card)
            pasteboardItem.setDataProvider(provider, forTypes: types)
            LazyCardPasteboardProvider.retain(provider)
        }

        let draggingItem = NSDraggingItem(pasteboardWriter: pasteboardItem)
        draggingItem.setDraggingFrame(frame, contents: dragImage)
        return [draggingItem]
    }

    private static func pasteboardTypes(for card: PasteCardViewModel) -> [NSPasteboard.PasteboardType] {
        switch card.kind {
        case .image:
            let imageType = NSPasteboard.PasteboardType(imageUTType(forPath: card.thumbnailPath ?? card.primaryFilePath).identifier)
            return [imageType, .fileURL]
        case .file:
            return [.fileURL]
        case .url:
            return [.URL, .string]
        case .html:
            return [.html, .string]
        case .rtf:
            return [.rtf, .string]
        case .color, .text, .unknown:
            return [.string]
        }
    }

    @MainActor
    private static func dragPreviewImage(for card: PasteCardViewModel) -> NSImage {
        if let path = card.thumbnailPath,
           let cached = ImageCache.shared.cachedImage(forPath: path, maxPixelSize: 512)
        {
            let copy = cached.copy() as? NSImage ?? cached
            copy.size = NSSize(width: 56, height: 56)
            return copy
        }
        if let path = card.primaryFilePath ?? card.thumbnailPath,
           FileManager.default.fileExists(atPath: path)
        {
            let icon = NSWorkspace.shared.icon(forFile: path)
            icon.size = NSSize(width: 48, height: 48)
            return icon
        }
        let symbolName = SearchWindowMetrics.symbolName(for: card.kind)
        if let symbol = NSImage(systemSymbolName: symbolName, accessibilityDescription: nil) {
            let config = NSImage.SymbolConfiguration(pointSize: 28, weight: .medium)
            let configured = symbol.withSymbolConfiguration(config) ?? symbol
            configured.size = NSSize(width: 40, height: 40)
            return configured
        }
        let fallback = NSImage(size: NSSize(width: 40, height: 40))
        return fallback
    }
}

/// Lazy AppKit `NSPasteboardItemDataProvider` that prefetches full card details asynchronously
/// when a drag begins and delivers them when the drop target requests data. If detail loading
/// times out, it leaves the pasteboard item empty rather than silently delivering a truncated
/// preview as full content.
private final class LazyCardPasteboardProvider: NSObject, NSPasteboardItemDataProvider {
    private static let retentionLock = NSLock()
    private static var activeProviders: [ObjectIdentifier: LazyCardPasteboardProvider] = [:]

    static func retain(_ provider: LazyCardPasteboardProvider) {
        retentionLock.lock()
        activeProviders[ObjectIdentifier(provider)] = provider
        retentionLock.unlock()
    }

    private static func release(_ provider: LazyCardPasteboardProvider) {
        retentionLock.lock()
        activeProviders.removeValue(forKey: ObjectIdentifier(provider))
        retentionLock.unlock()
    }

    private enum DetailLoadResult {
        case loaded(PasteDetailViewModel?)
        case timedOut
    }

    private final class PrefetchState: @unchecked Sendable {
        let condition = NSCondition()
        var isCompleted = false
        var detail: PasteDetailViewModel?
    }

    private let card: PasteCardViewModel
    private let detailTimeout: TimeInterval
    private let prefetchState = PrefetchState()

    init(
        card: PasteCardViewModel,
        loadDetailAsync: @escaping (@escaping @Sendable (PasteDetailViewModel?) -> Void) -> Void,
        detailTimeout: TimeInterval = 10.0
    ) {
        self.card = card
        self.detailTimeout = detailTimeout
        super.init()

        // Start prefetching immediately at drag start so the full payload is typically ready
        // before the user drops onto the target application.
        let state = prefetchState
        loadDetailAsync { detail in
            state.condition.lock()
            state.detail = detail
            state.isCompleted = true
            state.condition.broadcast()
            state.condition.unlock()
        }
    }

    private func awaitDetail() -> DetailLoadResult {
        let deadline = Date().addingTimeInterval(max(0, detailTimeout))
        prefetchState.condition.lock()
        defer { prefetchState.condition.unlock() }

        while !prefetchState.isCompleted {
            if !prefetchState.condition.wait(until: deadline) {
                return prefetchState.isCompleted ? .loaded(prefetchState.detail) : .timedOut
            }
        }
        return .loaded(prefetchState.detail)
    }

    func pasteboard(
        _ pasteboard: NSPasteboard?,
        item: NSPasteboardItem,
        provideDataForType type: NSPasteboard.PasteboardType
    ) {
        guard case let .loaded(detail) = awaitDetail() else {
            // Do not silently deliver truncated `card.preview` when full detail loading timed out.
            return
        }

        switch card.kind {
        case .image:
            let urls = CardDragProvider.fileURLs(for: card, detail: detail)
            if type == .fileURL {
                if let first = urls.first {
                    item.setString(first.absoluteString, forType: .fileURL)
                }
            } else if let first = urls.first, let data = try? Data(contentsOf: first) {
                item.setData(data, forType: type)
            }
        case .file:
            if type == .fileURL,
               let first = CardDragProvider.fileURLs(for: card, detail: detail).first
            {
                item.setString(first.absoluteString, forType: .fileURL)
            }
        case .url:
            if let raw = detail?.url ?? card.urlRaw {
                item.setString(raw, forType: type)
            }
        case .html:
            if type == .html {
                if let html = detail?.html ?? detail?.fullText {
                    item.setString(html, forType: .html)
                }
            } else if let text = detail?.fullText {
                item.setString(text, forType: .string)
            }
        case .rtf:
            if type == .rtf {
                if let rtf = detail?.rtf ?? detail?.fullText {
                    item.setString(rtf, forType: .rtf)
                }
            } else if let text = detail?.fullText {
                item.setString(text, forType: .string)
            }
        case .color:
            let hex = card.colorArgb.map { ColorFormatting.kotlinColorHexString(fromArgb: $0) } ?? card.preview
            item.setString(hex, forType: .string)
        case .text, .unknown:
            if let fullText = detail?.fullText {
                item.setString(fullText, forType: .string)
            }
        }
    }

    func pasteboardFinishedWithDataProvider(_ pasteboard: NSPasteboard) {
        Self.release(self)
    }
}
