import AppKit
import AVFoundation
import CrossPasteFFI
import Foundation
import ImageIO
import QuickLookThumbnailing

// MARK: - Animated Image (GIF / Animated WebP) Support

public enum AnimatedImageDetector {
    public static func isAnimatedImage(atPath path: String) -> Bool {
        let ext = (path as NSString).pathExtension.lowercased()
        guard ext == "gif" || ext == "webp" || ext == "apng" || ext == "png" else {
            return false
        }
        let url = URL(fileURLWithPath: path)
        guard let source = CGImageSourceCreateWithURL(url as CFURL, nil) else {
            return false
        }
        return CGImageSourceGetCount(source) > 1
    }
}


// MARK: - Video Thumbnail Cache & Extension Check

public final class VideoThumbnailCache: @unchecked Sendable {
    public static let shared = VideoThumbnailCache()

    private final class InFlightVideoRequest {
        let operation: BlockOperation
        var hasStarted = false
        var waiters: [UUID: @MainActor (NSImage?) -> Void]

        init(operation: BlockOperation, waiters: [UUID: @MainActor (NSImage?) -> Void]) {
            self.operation = operation
            self.waiters = waiters
        }
    }

    private let cache = NSCache<NSString, NSImage>()
    private let lock = NSLock()
    private var inFlight: [String: InFlightVideoRequest] = [:]
    private var _loadRequestCount: Int = 0
    private let queue: OperationQueue = {
        let q = OperationQueue()
        q.name = "com.crosspaste.macos.video-thumb"
        q.qualityOfService = .userInitiated
        q.maxConcurrentOperationCount = 2
        return q
    }()

    public init(countLimit: Int = 24, totalCostLimit: Int = 12 * 1024 * 1024) {
        cache.countLimit = max(countLimit, 1)
        cache.totalCostLimit = max(totalCostLimit, 1)
    }

    public func trim() {
        cache.removeAllObjects()
    }

    public static func isVideoFile(path: String) -> Bool {
        CrossPasteFFI.isVideoFilePath(path: path)
    }

    public func cachedThumbnail(forPath path: String) -> NSImage? {
        cache.object(forKey: path as NSString)
    }

    var loadRequestCountForTesting: Int {
        lock.lock()
        defer { lock.unlock() }
        return _loadRequestCount
    }

    func storeForTesting(_ image: NSImage, forPath path: String) {
        cache.setObject(
            image,
            forKey: path as NSString,
            cost: ImageCache.estimatedBitmapCost(for: image)
        )
    }

    /// Generates a video thumbnail off the main thread using `QLThumbnailGenerator` first
    /// (1:1 with Kotlin `MacosApi.swift:createVideoThumbnail`, supporting MKV/AVI/WebM/FLV/etc.
    /// when QuickLook plugins exist) with `AVAssetImageGenerator` fallback, coalescing concurrent
    /// requests for the same path and supporting per-waiter cancellation.
    @discardableResult
    public func loadThumbnail(
        path: String,
        maxPixelSize: CGFloat = 512,
        completion: @escaping @MainActor (NSImage?) -> Void
    ) -> ImageLoadToken? {
        if let existing = cache.object(forKey: path as NSString) {
            Task { @MainActor in
                completion(existing)
            }
            return nil
        }

        let waiterId = UUID()
        lock.lock()
        _loadRequestCount += 1
        if let existing = inFlight[path] {
            existing.waiters[waiterId] = completion
            lock.unlock()
            return ImageLoadToken { [weak self] in
                self?.cancelWaiter(path: path, waiterId: waiterId)
            }
        }

        let operation = BlockOperation()
        operation.addExecutionBlock { [weak self, weak operation] in
            guard let self, let operation else { return }
            self.lock.lock()
            guard let request = self.inFlight[path],
                  request.operation === operation,
                  !operation.isCancelled,
                  !request.waiters.isEmpty
            else {
                if self.inFlight[path]?.operation === operation {
                    self.inFlight.removeValue(forKey: path)
                }
                self.lock.unlock()
                return
            }
            request.hasStarted = true
            self.lock.unlock()

            let image: NSImage? = autoreleasepool {
                let url = URL(fileURLWithPath: path)
                return Self.generateViaQuickLook(url: url, maxPixelSize: maxPixelSize)
                    ?? Self.generateViaAVFoundation(url: url, maxPixelSize: maxPixelSize)
            }
            if let image {
                self.cache.setObject(
                    image,
                    forKey: path as NSString,
                    cost: ImageCache.estimatedBitmapCost(for: image)
                )
            }

            self.lock.lock()
            let callbacks: [@MainActor (NSImage?) -> Void]
            if self.inFlight[path]?.operation === operation,
               let finished = self.inFlight.removeValue(forKey: path)
            {
                callbacks = Array(finished.waiters.values)
            } else {
                callbacks = []
            }
            self.lock.unlock()

            guard !callbacks.isEmpty else { return }
            Task { @MainActor in
                for callback in callbacks {
                    callback(image)
                }
            }
        }
        inFlight[path] = InFlightVideoRequest(operation: operation, waiters: [waiterId: completion])
        lock.unlock()

        queue.addOperation(operation)
        return ImageLoadToken { [weak self] in
            self?.cancelWaiter(path: path, waiterId: waiterId)
        }
    }

    private func cancelWaiter(path: String, waiterId: UUID) {
        lock.lock()
        guard let request = inFlight[path] else {
            lock.unlock()
            return
        }
        request.waiters.removeValue(forKey: waiterId)
        let toCancel: BlockOperation?
        if request.waiters.isEmpty && !request.hasStarted {
            inFlight.removeValue(forKey: path)
            toCancel = request.operation
        } else {
            toCancel = nil
        }
        lock.unlock()
        toCancel?.cancel()
    }

    private static func generateViaQuickLook(url: URL, maxPixelSize: CGFloat) -> NSImage? {
        final class Box: @unchecked Sendable {
            private let lock = NSLock()
            private var image: NSImage?
            func set(_ img: NSImage?) {
                lock.lock()
                image = img
                lock.unlock()
            }
            func get() -> NSImage? {
                lock.lock()
                defer { lock.unlock() }
                return image
            }
        }

        let edge = max(maxPixelSize, 200)
        let request = QLThumbnailGenerator.Request(
            fileAt: url,
            size: CGSize(width: edge, height: edge),
            scale: 1.0,
            representationTypes: .thumbnail
        )
        let semaphore = DispatchSemaphore(value: 0)
        let box = Box()
        QLThumbnailGenerator.shared.generateBestRepresentation(for: request) { rep, _ in
            if let rep, rep.type == .thumbnail {
                let cg = rep.cgImage
                box.set(NSImage(cgImage: cg, size: NSSize(width: cg.width, height: cg.height)))
            }
            semaphore.signal()
        }
        _ = semaphore.wait(timeout: .now() + 3.0)
        return box.get()
    }

    private static func generateViaAVFoundation(url: URL, maxPixelSize: CGFloat) -> NSImage? {
        let asset = AVURLAsset(url: url)
        let generator = AVAssetImageGenerator(asset: asset)
        generator.appliesPreferredTrackTransform = true
        generator.maximumSize = CGSize(width: maxPixelSize, height: maxPixelSize)
        let time = CMTime(seconds: 0.1, preferredTimescale: 600)
        guard let cgImage = try? generator.copyCGImage(at: time, actualTime: nil) else {
            return nil
        }
        return NSImage(cgImage: cgImage, size: NSSize(width: cgImage.width, height: cgImage.height))
    }
}
