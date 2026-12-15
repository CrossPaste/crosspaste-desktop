import AppKit
import Foundation
import ImageIO
import QuickLookThumbnailing
import SwiftUI

/// Lightweight in-memory image cache that decodes thumbnails and source app icons off the main thread.
///
/// Transformed source app icons (`.sideCardCrop` / `.alphaTrim`) are stored in a dedicated cache
/// isolated from general clipboard image thumbnails so scrolling through large image histories never
/// evicts cropped app icons, and concurrent requests for the same key are coalesced (singleflight)
/// so identical icons are decoded and cropped only once.
public final class ImageCache: @unchecked Sendable {
    public static let shared = ImageCache()

    private let thumbnailCache = NSCache<NSString, NSImage>()
    private let lock = NSLock()
    private var sourceIconCache: [String: NSImage] = [:]
    private var sourceIconOrder: [String] = []
    private let maxSourceIconEntries: Int
    private var inFlight: [String: [@MainActor (NSImage?) -> Void]] = [:]
    private var _decodeCount: Int = 0

    private let decodeQueue = DispatchQueue(
        label: "com.crosspaste.macos.image-decode",
        qos: .userInitiated,
        attributes: .concurrent
    )

    public static let defaultThumbnailTotalCostLimitBytes: Int = 24 * 1024 * 1024

    public init(
        thumbnailCountLimit: Int = 128,
        maxSourceIconEntries: Int = 128,
        thumbnailTotalCostLimit: Int = ImageCache.defaultThumbnailTotalCostLimitBytes
    ) {
        self.thumbnailCache.countLimit = thumbnailCountLimit
        self.thumbnailCache.totalCostLimit = max(thumbnailTotalCostLimit, 1)
        self.maxSourceIconEntries = max(maxSourceIconEntries, 1)
    }

    /// Releases transient clipboard image thumbnails while keeping a bounded set of lightweight
    /// cropped source app icons so reopening the search panel stays snappy with minimal idle RAM.
    public func trimTransientCaches(maxRetainedSourceIcons: Int = 48) {
        thumbnailCache.removeAllObjects()
        lock.lock()
        let keepLimit = max(maxRetainedSourceIcons, 0)
        while sourceIconOrder.count > keepLimit {
            let evicted = sourceIconOrder.removeFirst()
            sourceIconCache.removeValue(forKey: evicted)
        }
        lock.unlock()
    }

    static func estimatedBitmapCost(for image: NSImage) -> Int {
        if let cgImage = image.cgImage(forProposedRect: nil, context: nil, hints: nil) {
            return max(cgImage.bytesPerRow * cgImage.height, 1)
        }
        let width = max(Int(image.size.width.rounded()), 1)
        let height = max(Int(image.size.height.rounded()), 1)
        return max(width * height * 4, 1)
    }

    /// Number of actual decode/transform operations performed by this cache instance (for testing).
    public var decodeCount: Int {
        lock.lock()
        defer { lock.unlock() }
        return _decodeCount
    }

    public func cachedImage(
        forPath path: String,
        maxPixelSize: Int,
        transform: SourceIconTransform = .none
    ) -> NSImage? {
        let key = cacheKey(path: path, maxPixelSize: maxPixelSize, transform: transform)
        if transform == .none {
            return thumbnailCache.object(forKey: key as NSString)
        }
        lock.lock()
        defer { lock.unlock() }
        return sourceIconCache[key]
    }

    public func loadImage(
        path: String,
        maxPixelSize: Int,
        transform: SourceIconTransform = .none,
        completion: @escaping @MainActor (NSImage?) -> Void
    ) {
        let key = cacheKey(path: path, maxPixelSize: maxPixelSize, transform: transform)
        if let existing = cachedImage(forPath: path, maxPixelSize: maxPixelSize, transform: transform) {
            Task { @MainActor in
                completion(existing)
            }
            return
        }

        // Coalesce concurrent requests for the same key so identical icons are never decoded or
        // cropped more than once simultaneously (singleflight).
        lock.lock()
        if transform != .none, let existing = sourceIconCache[key] {
            lock.unlock()
            Task { @MainActor in
                completion(existing)
            }
            return
        }
        if inFlight[key] != nil {
            inFlight[key]?.append(completion)
            lock.unlock()
            return
        }
        inFlight[key] = [completion]
        lock.unlock()

        decodeQueue.async { [weak self] in
            guard let self else { return }
            let decoded = Self.decodeThumbnail(atPath: path, maxPixelSize: maxPixelSize, transform: transform)

            self.lock.lock()
            self._decodeCount += 1
            if let decoded {
                if transform == .none {
                    self.thumbnailCache.setObject(
                        decoded,
                        forKey: key as NSString,
                        cost: Self.estimatedBitmapCost(for: decoded)
                    )
                } else {
                    if self.sourceIconCache[key] == nil {
                        self.sourceIconOrder.append(key)
                        if self.sourceIconOrder.count > self.maxSourceIconEntries {
                            let evicted = self.sourceIconOrder.removeFirst()
                            self.sourceIconCache.removeValue(forKey: evicted)
                        }
                    }
                    self.sourceIconCache[key] = decoded
                }
            }
            let callbacks = self.inFlight.removeValue(forKey: key) ?? []
            self.lock.unlock()

            Task { @MainActor in
                for callback in callbacks {
                    callback(decoded)
                }
            }
        }
    }

    private func cacheKey(path: String, maxPixelSize: Int, transform: SourceIconTransform) -> String {
        if transform == .none {
            return "\(path)#\(maxPixelSize)"
        }
        return "\(path)#\(maxPixelSize)#\(transform.rawValue)"
    }

    private static func decodeThumbnail(
        atPath path: String,
        maxPixelSize: Int,
        transform: SourceIconTransform
    ) -> NSImage? {
        let url = URL(fileURLWithPath: path)
        if let source = CGImageSourceCreateWithURL(url as CFURL, nil) {
            let options: [CFString: Any] = [
                kCGImageSourceCreateThumbnailFromImageAlways: true,
                kCGImageSourceShouldCacheImmediately: true,
                kCGImageSourceCreateThumbnailWithTransform: true,
                kCGImageSourceThumbnailMaxPixelSize: maxPixelSize,
            ]
            if let cgImage = CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary) {
                let output = SourceIconCropper.apply(transform, to: cgImage)
                return NSImage(cgImage: output, size: NSSize(width: output.width, height: output.height))
            }
        }
        if let fallback = NSImage(contentsOfFile: path) {
            if transform != .none,
               let cgImage = fallback.cgImage(forProposedRect: nil, context: nil, hints: nil)
            {
                let output = SourceIconCropper.apply(transform, to: cgImage)
                return NSImage(cgImage: output, size: NSSize(width: output.width, height: output.height))
            }
            return fallback
        }
        if (path as NSString).pathExtension.lowercased() == "svg",
           let svgImage = decodeSVGViaQuickLook(url: url, maxPixelSize: maxPixelSize)
        {
            if transform != .none,
               let cgImage = svgImage.cgImage(forProposedRect: nil, context: nil, hints: nil)
            {
                let output = SourceIconCropper.apply(transform, to: cgImage)
                return NSImage(cgImage: output, size: NSSize(width: output.width, height: output.height))
            }
            return svgImage
        }
        return nil
    }

    /// Renders `.svg` files via macOS's built-in QuickLookThumbnailing service (no WebKit in-process)
    /// when ImageIO cannot decode SVG directly, matching Kotlin's `UserImageFetcher` SVG support.
    private static func decodeSVGViaQuickLook(url: URL, maxPixelSize: Int) -> NSImage? {
        final class ResultBox: @unchecked Sendable {
            private let lock = NSLock()
            private var image: NSImage?

            func set(_ image: NSImage?) {
                lock.lock()
                self.image = image
                lock.unlock()
            }

            func get() -> NSImage? {
                lock.lock()
                defer { lock.unlock() }
                return image
            }
        }

        let edge = CGFloat(max(maxPixelSize, 64))
        let request = QLThumbnailGenerator.Request(
            fileAt: url,
            size: CGSize(width: edge, height: edge),
            scale: 1.0,
            representationTypes: .thumbnail
        )
        let semaphore = DispatchSemaphore(value: 0)
        let box = ResultBox()
        QLThumbnailGenerator.shared.generateBestRepresentation(for: request) { representation, _ in
            if let cgImage = representation?.cgImage {
                box.set(
                    NSImage(
                        cgImage: cgImage,
                        size: NSSize(width: cgImage.width, height: cgImage.height)
                    )
                )
            }
            semaphore.signal()
        }
        _ = semaphore.wait(timeout: .now() + 1.5)
        return box.get()
    }
}

/// SwiftUI view that renders a cached image or decodes it off the main thread via `ImageCache`,
/// distinguishing loading, loaded, and failed states so corrupt/missing images never spin forever.
public struct AsyncCachedImage<Placeholder: View, Failure: View>: View {
    private enum LoadState {
        case loading
        case loaded(NSImage)
        case failed
    }

    public let path: String
    public let maxPixelSize: Int
    public let transform: SourceIconTransform
    public let fixedHeight: CGFloat?
    public let maxWidth: CGFloat?
    public let onImageResolved: ((NSImage) -> Void)?
    @ViewBuilder public let placeholder: () -> Placeholder
    @ViewBuilder public let failure: () -> Failure

    @State private var state: LoadState = .loading

    public init(
        path: String,
        maxPixelSize: Int,
        transform: SourceIconTransform = .none,
        fixedHeight: CGFloat? = nil,
        maxWidth: CGFloat? = nil,
        onImageResolved: ((NSImage) -> Void)? = nil,
        @ViewBuilder placeholder: @escaping () -> Placeholder,
        @ViewBuilder failure: @escaping () -> Failure
    ) {
        self.path = path
        self.maxPixelSize = maxPixelSize
        self.transform = transform
        self.fixedHeight = fixedHeight
        self.maxWidth = maxWidth
        self.onImageResolved = onImageResolved
        self.placeholder = placeholder
        self.failure = failure
    }

    @ViewBuilder
    private func renderedImage(_ image: NSImage) -> some View {
        if let fixedHeight {
            let capWidth = maxWidth ?? .greatestFiniteMagnitude
            let displaySize = SourceIconCropper.sideCardDisplaySize(
                imageSize: image.size,
                titleHeight: fixedHeight,
                maxWidth: capWidth
            )
            Image(nsImage: image)
                .resizable()
                .interpolation(.high)
                .frame(width: displaySize.width, height: displaySize.height)
                .frame(width: displaySize.width, height: fixedHeight, alignment: .trailing)
        } else {
            Image(nsImage: image)
                .resizable()
                .interpolation(.high)
                .scaledToFit()
        }
    }

    public var body: some View {
        // Fast path: when already cached (the common case during scrolling), render directly
        // without spawning a SwiftUI `.task` or mutating `@State`.
        if let cached = ImageCache.shared.cachedImage(forPath: path, maxPixelSize: maxPixelSize, transform: transform) {
            let _ = onImageResolved?(cached)
            renderedImage(cached)
        } else {
            Group {
                switch state {
                case .loading:
                    placeholder()
                case let .loaded(image):
                    let _ = onImageResolved?(image)
                    renderedImage(image)
                case .failed:
                    failure()
                }
            }
            .task(id: "\(path)#\(maxPixelSize)#\(transform.rawValue)") {
                if let cached = ImageCache.shared.cachedImage(forPath: path, maxPixelSize: maxPixelSize, transform: transform) {
                    onImageResolved?(cached)
                    state = .loaded(cached)
                    return
                }
                state = .loading
                let expectedPath = path
                let expectedSize = maxPixelSize
                let expectedTransform = transform
                ImageCache.shared.loadImage(
                    path: expectedPath,
                    maxPixelSize: expectedSize,
                    transform: expectedTransform
                ) { image in
                    guard path == expectedPath && maxPixelSize == expectedSize && transform == expectedTransform else { return }
                    if let image {
                        onImageResolved?(image)
                        state = .loaded(image)
                    } else {
                        state = .failed
                    }
                }
            }
        }
    }
}
