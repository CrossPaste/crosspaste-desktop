import AppKit
import Darwin
import Foundation
import ImageIO
import QuickLookThumbnailing
import SwiftUI

/// Reclaims freed/fragmented dirty pages across Darwin malloc zones after idle UI teardown.
public enum MemoryPressureReleaser {
    /// Requests every registered Darwin malloc zone to return unused dirty pages to the kernel.
    ///
    /// Because `NSWindow.close()` and SwiftUI hosting teardown release some CoreAnimation and
    /// AppKit allocations on the following runloop flush, `deferAfterFlush: true` also schedules
    /// a second relief pass after the current transaction drains.
    @MainActor
    public static func relieveIdleMemory(deferAfterFlush: Bool = true) {
        _ = malloc_zone_pressure_relief(nil, 0)
        guard deferAfterFlush else { return }
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.15) {
            _ = malloc_zone_pressure_relief(nil, 0)
        }
    }
}

/// Handle for revoking an individual waiter from a pending `ImageCache` decode request.
public final class ImageLoadToken: @unchecked Sendable {
    private let lock = NSLock()
    private var cancelAction: (() -> Void)?

    init(cancelAction: @escaping () -> Void) {
        self.cancelAction = cancelAction
    }

    public func cancel() {
        lock.lock()
        let action = cancelAction
        cancelAction = nil
        lock.unlock()
        action?()
    }
}

private final class AsyncLoadCancellationState: @unchecked Sendable {
    private let lock = NSLock()
    private var isCancelled = false
    private var token: ImageLoadToken?
    private var continuation: CheckedContinuation<NSImage?, Never>?

    func attach(continuation: CheckedContinuation<NSImage?, Never>) -> Bool {
        lock.lock()
        if isCancelled {
            lock.unlock()
            continuation.resume(returning: nil)
            return false
        }
        self.continuation = continuation
        lock.unlock()
        return true
    }

    func setToken(_ token: ImageLoadToken) {
        lock.lock()
        if isCancelled {
            lock.unlock()
            token.cancel()
            return
        }
        self.token = token
        lock.unlock()
    }

    func resume(with image: NSImage?) {
        lock.lock()
        let cont = continuation
        continuation = nil
        token = nil
        lock.unlock()
        cont?.resume(returning: image)
    }

    func cancel() {
        lock.lock()
        isCancelled = true
        let tok = token
        token = nil
        let cont = continuation
        continuation = nil
        lock.unlock()
        tok?.cancel()
        cont?.resume(returning: nil)
    }
}

/// Lightweight in-memory image cache that decodes thumbnails and source app icons off the main thread.
///
/// Transformed source app icons (`.sideCardCrop` / `.alphaTrim`) are stored in a dedicated cache
/// isolated from general clipboard image thumbnails so scrolling through large image histories never
/// evicts cropped app icons, and concurrent requests for the same key are coalesced (singleflight)
/// so identical icons are decoded and cropped only once.
public final class ImageCache: @unchecked Sendable {
    public static let shared = ImageCache()

    private final class InFlightRequest {
        let operation: BlockOperation
        var hasStarted: Bool = false
        var waiters: [UUID: @MainActor (NSImage?) -> Void]

        init(operation: BlockOperation, waiters: [UUID: @MainActor (NSImage?) -> Void]) {
            self.operation = operation
            self.waiters = waiters
        }
    }

    private let thumbnailCache = NSCache<NSString, NSImage>()
    private let lock = NSLock()
    private var sourceIconCache: [String: NSImage] = [:]
    private var sourceIconOrder: [String] = []
    private let maxSourceIconEntries: Int
    private var inFlight: [String: InFlightRequest] = [:]
    private var _decodeCount: Int = 0
    private let onDecodeStartForTesting: (@Sendable (String) -> Void)?

    public static let maxConcurrentImageDecodes: Int = 4

    private let decodeQueue: OperationQueue = {
        let queue = OperationQueue()
        queue.name = "com.crosspaste.macos.image-decode"
        queue.qualityOfService = .userInitiated
        queue.maxConcurrentOperationCount = ImageCache.maxConcurrentImageDecodes
        return queue
    }()

    public static let defaultThumbnailTotalCostLimitBytes: Int = 24 * 1024 * 1024

    public init(
        thumbnailCountLimit: Int = 128,
        maxSourceIconEntries: Int = 128,
        thumbnailTotalCostLimit: Int = ImageCache.defaultThumbnailTotalCostLimitBytes
    ) {
        self.thumbnailCache.countLimit = thumbnailCountLimit
        self.thumbnailCache.totalCostLimit = max(thumbnailTotalCostLimit, 1)
        self.maxSourceIconEntries = max(maxSourceIconEntries, 1)
        self.onDecodeStartForTesting = nil
    }

    init(
        thumbnailCountLimit: Int = 128,
        maxSourceIconEntries: Int = 128,
        thumbnailTotalCostLimit: Int = ImageCache.defaultThumbnailTotalCostLimitBytes,
        onDecodeStartForTesting: (@Sendable (String) -> Void)?
    ) {
        self.thumbnailCache.countLimit = thumbnailCountLimit
        self.thumbnailCache.totalCostLimit = max(thumbnailTotalCostLimit, 1)
        self.maxSourceIconEntries = max(maxSourceIconEntries, 1)
        self.onDecodeStartForTesting = onDecodeStartForTesting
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

    /// Loads and caches an image asynchronously, automatically revoking this waiter if the
    /// enclosing Swift concurrency `Task` is cancelled (cancelling the queued decode operation
    /// when no other waiters remain for the same cache key).
    public func loadImage(
        path: String,
        maxPixelSize: Int,
        transform: SourceIconTransform = .none
    ) async -> NSImage? {
        if let existing = cachedImage(forPath: path, maxPixelSize: maxPixelSize, transform: transform) {
            return existing
        }
        if Task.isCancelled {
            return nil
        }

        let cancellationState = AsyncLoadCancellationState()
        return await withTaskCancellationHandler {
            await withCheckedContinuation { continuation in
                guard cancellationState.attach(continuation: continuation) else {
                    return
                }
                let token = loadImage(
                    path: path,
                    maxPixelSize: maxPixelSize,
                    transform: transform
                ) { image in
                    cancellationState.resume(with: image)
                }
                if let token {
                    cancellationState.setToken(token)
                }
            }
        } onCancel: {
            cancellationState.cancel()
        }
    }

    @discardableResult
    public func loadImage(
        path: String,
        maxPixelSize: Int,
        transform: SourceIconTransform = .none,
        completion: @escaping @MainActor (NSImage?) -> Void
    ) -> ImageLoadToken? {
        let key = cacheKey(path: path, maxPixelSize: maxPixelSize, transform: transform)
        if let existing = cachedImage(forPath: path, maxPixelSize: maxPixelSize, transform: transform) {
            Task { @MainActor in
                completion(existing)
            }
            return nil
        }

        // Coalesce concurrent requests for the same key so identical icons are never decoded or
        // cropped more than once simultaneously (singleflight).
        lock.lock()
        if transform != .none, let existing = sourceIconCache[key] {
            lock.unlock()
            Task { @MainActor in
                completion(existing)
            }
            return nil
        }
        let waiterId = UUID()
        if let existingRequest = inFlight[key] {
            existingRequest.waiters[waiterId] = completion
            lock.unlock()
            return ImageLoadToken { [weak self] in
                self?.cancelWaiter(key: key, waiterId: waiterId)
            }
        }

        let operation = BlockOperation()
        operation.addExecutionBlock { [weak self, weak operation] in
            guard let self, let operation else { return }
            self.lock.lock()
            guard let request = self.inFlight[key],
                  request.operation === operation,
                  !operation.isCancelled,
                  !request.waiters.isEmpty
            else {
                if self.inFlight[key]?.operation === operation {
                    self.inFlight.removeValue(forKey: key)
                }
                self.lock.unlock()
                return
            }
            request.hasStarted = true
            self.lock.unlock()

            self.onDecodeStartForTesting?(key)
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
            let callbacks: [@MainActor (NSImage?) -> Void]
            if self.inFlight[key]?.operation === operation,
               let finished = self.inFlight.removeValue(forKey: key)
            {
                callbacks = Array(finished.waiters.values)
            } else {
                callbacks = []
            }
            self.lock.unlock()

            guard !callbacks.isEmpty else { return }
            Task { @MainActor in
                for callback in callbacks {
                    callback(decoded)
                }
            }
        }

        inFlight[key] = InFlightRequest(operation: operation, waiters: [waiterId: completion])
        lock.unlock()

        decodeQueue.addOperation(operation)
        return ImageLoadToken { [weak self] in
            self?.cancelWaiter(key: key, waiterId: waiterId)
        }
    }

    private func cancelWaiter(key: String, waiterId: UUID) {
        lock.lock()
        guard let request = inFlight[key] else {
            lock.unlock()
            return
        }
        request.waiters.removeValue(forKey: waiterId)
        let operationToCancel: BlockOperation?
        if request.waiters.isEmpty && !request.hasStarted {
            inFlight.removeValue(forKey: key)
            operationToCancel = request.operation
        } else {
            operationToCancel = nil
        }
        lock.unlock()

        operationToCancel?.cancel()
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
        let sourceOptions: [CFString: Any] = [kCGImageSourceShouldCache: false]
        if let source = CGImageSourceCreateWithURL(url as CFURL, sourceOptions as CFDictionary) {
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
                let image = await ImageCache.shared.loadImage(
                    path: expectedPath,
                    maxPixelSize: expectedSize,
                    transform: expectedTransform
                )
                guard !Task.isCancelled,
                      path == expectedPath,
                      maxPixelSize == expectedSize,
                      transform == expectedTransform
                else {
                    return
                }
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
