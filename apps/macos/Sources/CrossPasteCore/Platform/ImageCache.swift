import AppKit
import Darwin
import Foundation
import ImageIO
import QuickLookThumbnailing
import SwiftUI

/// Non-publishing scroll velocity tracker shared across the horizontal card strip via SwiftUI
/// `@Environment(\.cardScrollActivity)`.
///
/// Updates never publish to `ObservableObject` so high-frequency 120 Hz scroll events never
/// invalidate views. When stationary or slow-scrolling, `waitUntilReadyToLoad()` returns
/// immediately with 0 ms delay; during fast flings (`>= fastScrollVelocityThresholdPtPerSec`),
/// uncached heavy decodes/parses wait in short slices so cards flashed past are cancelled by
/// SwiftUI before doing any I/O, image decompression, or Rust FFI rich-text parsing.
@MainActor
public final class CardScrollActivityTracker {
    public nonisolated static let defaultFastVelocityThresholdPtPerSec: CGFloat = 1200
    public nonisolated static let defaultIdleSettleWindowNs: UInt64 = 110_000_000 // 110 ms
    public nonisolated static let defaultPollSliceNs: UInt64 = 65_000_000 // 65 ms
    public nonisolated static let defaultReliefDistanceThresholdPt: CGFloat = 2400
    public nonisolated static let defaultReliefCooldownNs: UInt64 = 3_000_000_000 // 3 s

    public let fastVelocityThresholdPtPerSec: CGFloat
    public let idleSettleWindowNs: UInt64
    public let pollSliceNs: UInt64
    public var onSettledAfterLargeScroll: (@MainActor () -> Void)?

    private var lastOffsetX: CGFloat?
    private var lastScrollTimeNs: UInt64 = 0
    private var smoothedVelocityPtPerSec: CGFloat = 0
    private var accumulatedDistanceSinceReliefPt: CGFloat = 0
    private var lastReliefTimeNs: UInt64 = 0
    private var settleTask: Task<Void, Never>?

    public init(
        fastVelocityThresholdPtPerSec: CGFloat = CardScrollActivityTracker.defaultFastVelocityThresholdPtPerSec,
        idleSettleWindowNs: UInt64 = CardScrollActivityTracker.defaultIdleSettleWindowNs,
        pollSliceNs: UInt64 = CardScrollActivityTracker.defaultPollSliceNs,
        onSettledAfterLargeScroll: (@MainActor () -> Void)? = nil
    ) {
        self.fastVelocityThresholdPtPerSec = fastVelocityThresholdPtPerSec
        self.idleSettleWindowNs = idleSettleWindowNs
        self.pollSliceNs = pollSliceNs
        self.onSettledAfterLargeScroll = onSettledAfterLargeScroll
    }

    deinit {
        settleTask?.cancel()
    }

    public func reset() {
        lastOffsetX = nil
        lastScrollTimeNs = 0
        smoothedVelocityPtPerSec = 0
        accumulatedDistanceSinceReliefPt = 0
        settleTask?.cancel()
        settleTask = nil
    }

    public func recordScrollOffset(
        _ offsetX: CGFloat,
        nowNs: UInt64 = DispatchTime.now().uptimeNanoseconds
    ) {
        if let prevOffset = lastOffsetX {
            let delta = abs(offsetX - prevOffset)
            guard delta > 0.5 else { return }
            accumulatedDistanceSinceReliefPt += delta
            if nowNs > lastScrollTimeNs {
                let dtNs = nowNs - lastScrollTimeNs
                if dtNs > 0 && dtNs < 250_000_000 {
                    let instantVelocity = delta / (CGFloat(dtNs) / 1_000_000_000.0)
                    smoothedVelocityPtPerSec = max(instantVelocity, smoothedVelocityPtPerSec * 0.65)
                } else {
                    smoothedVelocityPtPerSec = 0
                }
            }
            lastOffsetX = offsetX
            lastScrollTimeNs = nowNs
            scheduleSettleReliefIfNeeded()
        } else {
            lastOffsetX = offsetX
            lastScrollTimeNs = nowNs
            smoothedVelocityPtPerSec = 0
        }
    }

    public func isFastScrolling(nowNs: UInt64 = DispatchTime.now().uptimeNanoseconds) -> Bool {
        guard lastScrollTimeNs > 0, nowNs >= lastScrollTimeNs else { return false }
        let elapsedNs = nowNs - lastScrollTimeNs
        guard elapsedNs <= idleSettleWindowNs else { return false }
        return smoothedVelocityPtPerSec >= fastVelocityThresholdPtPerSec
    }

    /// Suspends while the horizontal card strip is actively fast-scrolling, returning `true` once
    /// scrolling slows or pauses (or immediately if already slow/stationary), and `false` if the
    /// enclosing Swift `Task` is cancelled while waiting.
    public func waitUntilReadyToLoad(maxWaitSlices: Int = 40) async -> Bool {
        if Task.isCancelled { return false }
        if !isFastScrolling() { return true }
        for _ in 0 ..< maxWaitSlices {
            do {
                try await Task.sleep(nanoseconds: pollSliceNs)
            } catch {
                return false
            }
            if Task.isCancelled { return false }
            if !isFastScrolling() { return true }
        }
        return !Task.isCancelled
    }

    private func scheduleSettleReliefIfNeeded() {
        guard onSettledAfterLargeScroll != nil,
              accumulatedDistanceSinceReliefPt >= Self.defaultReliefDistanceThresholdPt
        else {
            return
        }
        settleTask?.cancel()
        settleTask = Task { @MainActor [weak self] in
            do {
                try await Task.sleep(nanoseconds: 700_000_000)
            } catch {
                return
            }
            guard let self, !Task.isCancelled else { return }
            let now = DispatchTime.now().uptimeNanoseconds
            guard !self.isFastScrolling(nowNs: now) else { return }
            if self.lastReliefTimeNs == 0 || now &- self.lastReliefTimeNs >= Self.defaultReliefCooldownNs {
                self.lastReliefTimeNs = now
                self.accumulatedDistanceSinceReliefPt = 0
                self.onSettledAfterLargeScroll?()
            }
        }
    }
}

private struct CardScrollActivityEnvironmentKey: EnvironmentKey {
    static let defaultValue: CardScrollActivityTracker? = nil
}

public extension EnvironmentValues {
    var cardScrollActivity: CardScrollActivityTracker? {
        get { self[CardScrollActivityEnvironmentKey.self] }
        set { self[CardScrollActivityEnvironmentKey.self] = newValue }
    }
}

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

    private struct CachedEntry {
        let image: NSImage
        let cost: Int
    }

    private let lock = NSLock()
    private var thumbnailEntries: [String: CachedEntry] = [:]
    private var thumbnailOrder: [String] = []
    private var thumbnailTotalCost: Int = 0
    private let thumbnailCountLimit: Int
    private let thumbnailTotalCostLimit: Int
    private var sourceIconCache: [String: NSImage] = [:]
    private var sourceIconOrder: [String] = []
    private let maxSourceIconEntries: Int
    private var inFlight: [String: InFlightRequest] = [:]
    private var _decodeCount: Int = 0
    private let onDecodeStartForTesting: (@Sendable (String) -> Void)?

    public static let maxConcurrentImageDecodes: Int = 2

    private let decodeQueue: OperationQueue = {
        let queue = OperationQueue()
        queue.name = "com.crosspaste.macos.image-decode"
        queue.qualityOfService = .userInitiated
        queue.maxConcurrentOperationCount = ImageCache.maxConcurrentImageDecodes
        return queue
    }()

    /// Active thumbnail cache byte budget (`8 MB` CPU bitmap ≈ `16 MB` total including paired
    /// CoreAnimation texture backing, sized for ~10 visible cards plus overscan).
    public static let defaultThumbnailTotalCostLimitBytes: Int = 8 * 1024 * 1024
    public static let defaultThumbnailCountLimit: Int = 24
    public static let defaultMaxSourceIconEntries: Int = 32

    public init(
        thumbnailCountLimit: Int = ImageCache.defaultThumbnailCountLimit,
        maxSourceIconEntries: Int = ImageCache.defaultMaxSourceIconEntries,
        thumbnailTotalCostLimit: Int = ImageCache.defaultThumbnailTotalCostLimitBytes
    ) {
        self.thumbnailCountLimit = max(thumbnailCountLimit, 1)
        self.thumbnailTotalCostLimit = max(thumbnailTotalCostLimit, 1)
        self.maxSourceIconEntries = max(maxSourceIconEntries, 1)
        self.onDecodeStartForTesting = nil
    }

    init(
        thumbnailCountLimit: Int = ImageCache.defaultThumbnailCountLimit,
        maxSourceIconEntries: Int = ImageCache.defaultMaxSourceIconEntries,
        thumbnailTotalCostLimit: Int = ImageCache.defaultThumbnailTotalCostLimitBytes,
        onDecodeStartForTesting: (@Sendable (String) -> Void)?
    ) {
        self.thumbnailCountLimit = max(thumbnailCountLimit, 1)
        self.thumbnailTotalCostLimit = max(thumbnailTotalCostLimit, 1)
        self.maxSourceIconEntries = max(maxSourceIconEntries, 1)
        self.onDecodeStartForTesting = onDecodeStartForTesting
    }

    /// Current thumbnail entry count (for tests and diagnostics).
    var currentThumbnailEntryCount: Int {
        lock.lock()
        defer { lock.unlock() }
        return thumbnailEntries.count
    }

    /// Current total estimated bitmap cost in bytes retained in the thumbnail LRU (for tests).
    var currentThumbnailTotalCostBytes: Int {
        lock.lock()
        defer { lock.unlock() }
        return thumbnailTotalCost
    }

    /// Releases transient clipboard image thumbnails while keeping a bounded set of lightweight
    /// cropped source app icons so reopening the search panel stays snappy with minimal idle RAM.
    public func trimTransientCaches(maxRetainedSourceIcons: Int = 24) {
        lock.lock()
        thumbnailEntries.removeAll(keepingCapacity: false)
        thumbnailOrder.removeAll(keepingCapacity: false)
        thumbnailTotalCost = 0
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
        transform: SourceIconTransform = .none,
        maxCropHeightPx: Int? = nil
    ) -> NSImage? {
        let key = cacheKey(
            path: path,
            maxPixelSize: maxPixelSize,
            transform: transform,
            maxCropHeightPx: maxCropHeightPx
        )
        lock.lock()
        defer { lock.unlock() }
        if transform == .none {
            guard let entry = thumbnailEntries[key] else { return nil }
            touchKeyLocked(key, in: &thumbnailOrder)
            return entry.image
        }
        guard let icon = sourceIconCache[key] else { return nil }
        touchKeyLocked(key, in: &sourceIconOrder)
        return icon
    }

    /// Loads and caches an image asynchronously, automatically revoking this waiter if the
    /// enclosing Swift concurrency `Task` is cancelled (cancelling the queued decode operation
    /// when no other waiters remain for the same cache key).
    public func loadImage(
        path: String,
        maxPixelSize: Int,
        transform: SourceIconTransform = .none,
        maxCropHeightPx: Int? = nil
    ) async -> NSImage? {
        if let existing = cachedImage(
            forPath: path,
            maxPixelSize: maxPixelSize,
            transform: transform,
            maxCropHeightPx: maxCropHeightPx
        ) {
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
                    transform: transform,
                    maxCropHeightPx: maxCropHeightPx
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
        maxCropHeightPx: Int? = nil,
        completion: @escaping @MainActor (NSImage?) -> Void
    ) -> ImageLoadToken? {
        let key = cacheKey(
            path: path,
            maxPixelSize: maxPixelSize,
            transform: transform,
            maxCropHeightPx: maxCropHeightPx
        )
        if let existing = cachedImage(
            forPath: path,
            maxPixelSize: maxPixelSize,
            transform: transform,
            maxCropHeightPx: maxCropHeightPx
        ) {
            Task { @MainActor in
                completion(existing)
            }
            return nil
        }

        // Coalesce concurrent requests for the same key so identical icons are never decoded or
        // cropped more than once simultaneously (singleflight).
        lock.lock()
        if transform == .none, let existing = thumbnailEntries[key]?.image {
            touchKeyLocked(key, in: &thumbnailOrder)
            lock.unlock()
            Task { @MainActor in
                completion(existing)
            }
            return nil
        }
        if transform != .none, let existing = sourceIconCache[key] {
            touchKeyLocked(key, in: &sourceIconOrder)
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
            let decoded = Self.decodeThumbnail(
                atPath: path,
                maxPixelSize: maxPixelSize,
                transform: transform,
                maxCropHeightPx: maxCropHeightPx
            )

            self.lock.lock()
            self._decodeCount += 1
            if let decoded {
                if transform == .none {
                    self.insertThumbnailLocked(decoded, forKey: key)
                } else {
                    if self.sourceIconCache[key] == nil {
                        self.sourceIconOrder.append(key)
                        while self.sourceIconOrder.count > self.maxSourceIconEntries {
                            let evicted = self.sourceIconOrder.removeFirst()
                            self.sourceIconCache.removeValue(forKey: evicted)
                        }
                    } else {
                        self.touchKeyLocked(key, in: &self.sourceIconOrder)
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

    private func touchKeyLocked(_ key: String, in order: inout [String]) {
        if order.last == key { return }
        if let idx = order.firstIndex(of: key) {
            order.remove(at: idx)
        }
        order.append(key)
    }

    private func insertThumbnailLocked(_ image: NSImage, forKey key: String) {
        let cost = Self.estimatedBitmapCost(for: image)
        if let previous = thumbnailEntries[key] {
            thumbnailTotalCost = max(0, thumbnailTotalCost - previous.cost)
        }
        thumbnailEntries[key] = CachedEntry(image: image, cost: cost)
        thumbnailTotalCost += cost
        touchKeyLocked(key, in: &thumbnailOrder)

        while thumbnailOrder.count > thumbnailCountLimit
            || (thumbnailTotalCost > thumbnailTotalCostLimit && thumbnailOrder.count > 1)
        {
            let evictedKey = thumbnailOrder.removeFirst()
            if let evicted = thumbnailEntries.removeValue(forKey: evictedKey) {
                thumbnailTotalCost = max(0, thumbnailTotalCost - evicted.cost)
            }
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

    private func cacheKey(
        path: String,
        maxPixelSize: Int,
        transform: SourceIconTransform,
        maxCropHeightPx: Int?
    ) -> String {
        let cropSuffix = maxCropHeightPx.map { "#h\($0)" } ?? ""
        if transform == .none {
            return "\(path)#\(maxPixelSize)\(cropSuffix)"
        }
        return "\(path)#\(maxPixelSize)#\(transform.rawValue)\(cropSuffix)"
    }

    private static func cropTopSliceIfNeeded(_ cgImage: CGImage, maxCropHeightPx: Int?) -> CGImage {
        guard let maxHeight = maxCropHeightPx, maxHeight > 0, cgImage.height > maxHeight else {
            return cgImage
        }
        let cropRect = CGRect(x: 0, y: 0, width: cgImage.width, height: maxHeight)
        return SourceIconCropper.materializeCroppedImage(cgImage, rect: cropRect) ?? cgImage
    }

    private static func downsampleCGImageIfNeeded(_ cgImage: CGImage, maxPixelSize: Int) -> CGImage {
        let maxEdge = max(cgImage.width, cgImage.height)
        guard maxPixelSize > 0, maxEdge > maxPixelSize else {
            return cgImage
        }
        let scale = CGFloat(maxPixelSize) / CGFloat(maxEdge)
        let targetW = max(1, Int((CGFloat(cgImage.width) * scale).rounded()))
        let targetH = max(1, Int((CGFloat(cgImage.height) * scale).rounded()))
        let fallbackSpace = CGColorSpace(name: CGColorSpace.sRGB) ?? CGColorSpaceCreateDeviceRGB()
        let preferredSpace: CGColorSpace = {
            if let sourceSpace = cgImage.colorSpace,
               sourceSpace.model == .rgb,
               sourceSpace.supportsOutput
            {
                return sourceSpace
            }
            return fallbackSpace
        }()
        let bitmapInfo = CGImageAlphaInfo.premultipliedLast.rawValue
        let ctx = CGContext(
            data: nil,
            width: targetW,
            height: targetH,
            bitsPerComponent: 8,
            bytesPerRow: 0,
            space: preferredSpace,
            bitmapInfo: bitmapInfo
        ) ?? CGContext(
            data: nil,
            width: targetW,
            height: targetH,
            bitsPerComponent: 8,
            bytesPerRow: 0,
            space: fallbackSpace,
            bitmapInfo: bitmapInfo
        )
        guard let ctx else {
            return cgImage
        }
        ctx.interpolationQuality = .high
        ctx.draw(cgImage, in: CGRect(x: 0, y: 0, width: targetW, height: targetH))
        return ctx.makeImage() ?? cgImage
    }

    private static func decodeThumbnail(
        atPath path: String,
        maxPixelSize: Int,
        transform: SourceIconTransform,
        maxCropHeightPx: Int?
    ) -> NSImage? {
        autoreleasepool {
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
                    let transformed = SourceIconCropper.apply(transform, to: cgImage)
                    let output = cropTopSliceIfNeeded(transformed, maxCropHeightPx: maxCropHeightPx)
                    return NSImage(cgImage: output, size: NSSize(width: output.width, height: output.height))
                }
            }
            if let fallback = NSImage(contentsOfFile: path) {
                if let cgImage = fallback.cgImage(forProposedRect: nil, context: nil, hints: nil) {
                    let bounded = downsampleCGImageIfNeeded(cgImage, maxPixelSize: maxPixelSize)
                    let transformed = SourceIconCropper.apply(transform, to: bounded)
                    let output = cropTopSliceIfNeeded(transformed, maxCropHeightPx: maxCropHeightPx)
                    return NSImage(cgImage: output, size: NSSize(width: output.width, height: output.height))
                }
                return fallback
            }
            if (path as NSString).pathExtension.lowercased() == "svg",
               let svgImage = decodeSVGViaQuickLook(url: url, maxPixelSize: maxPixelSize)
            {
                if let cgImage = svgImage.cgImage(forProposedRect: nil, context: nil, hints: nil) {
                    let transformed = SourceIconCropper.apply(transform, to: cgImage)
                    let output = cropTopSliceIfNeeded(transformed, maxCropHeightPx: maxCropHeightPx)
                    return NSImage(cgImage: output, size: NSSize(width: output.width, height: output.height))
                }
                return svgImage
            }
            return nil
        }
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

    @Environment(\.cardScrollActivity) private var scrollActivity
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
                guard await (scrollActivity?.waitUntilReadyToLoad() ?? true) else {
                    return
                }
                if let cached = ImageCache.shared.cachedImage(forPath: path, maxPixelSize: maxPixelSize, transform: transform) {
                    onImageResolved?(cached)
                    state = .loaded(cached)
                    return
                }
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
            .onDisappear {
                state = .loading
            }
        }
    }
}
