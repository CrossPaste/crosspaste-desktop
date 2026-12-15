import AppKit
import CoreGraphics
import CrossPasteFFI
import Foundation
import ImageIO

/// macOS cached adapter over shared Rust `crosspaste-ui-core::color` dominant icon color
/// extraction (1:1 port of Kotlin `DesktopIconColorExtractor.kt`).
public final class IconColorExtractor: @unchecked Sendable {
    public static let shared = IconColorExtractor()

    private final class InFlightColorRequest {
        let operation: BlockOperation
        var hasStarted = false
        var waiters: [UUID: @MainActor (Int32?) -> Void]

        init(operation: BlockOperation, waiters: [UUID: @MainActor (Int32?) -> Void]) {
            self.operation = operation
            self.waiters = waiters
        }
    }

    private let lock = NSLock()
    private var cache: [String: Int32?] = [:]
    private var cacheOrder: [String] = []
    private let maxEntries: Int
    private var inFlight: [String: InFlightColorRequest] = [:]
    private let workQueue: OperationQueue = {
        let q = OperationQueue()
        q.name = "com.crosspaste.macos.icon-color-extractor"
        q.qualityOfService = .userInitiated
        q.maxConcurrentOperationCount = 2
        return q
    }()

    public init(maxEntries: Int = 128) {
        self.maxEntries = max(maxEntries, 1)
    }

    public func trim(maxRetained: Int = 48) {
        lock.lock()
        let keep = max(maxRetained, 0)
        while cacheOrder.count > keep {
            let evicted = cacheOrder.removeFirst()
            cache.removeValue(forKey: evicted)
        }
        lock.unlock()
    }

    public func cachedColorArgb(forPath path: String) -> Int32?? {
        lock.lock()
        defer { lock.unlock() }
        guard let value = cache[path] else { return nil }
        touchOrderLocked(path)
        return value
    }

    @discardableResult
    public func extractColorArgb(
        forPath path: String,
        completion: @escaping @MainActor (Int32?) -> Void
    ) -> ImageLoadToken? {
        lock.lock()
        if let existing = cache[path] {
            touchOrderLocked(path)
            lock.unlock()
            Task { @MainActor in
                completion(existing)
            }
            return nil
        }
        let waiterId = UUID()
        if let existingRequest = inFlight[path] {
            existingRequest.waiters[waiterId] = completion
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

            let argb = autoreleasepool { Self.extractFromFile(atPath: path) }
            self.lock.lock()
            self.cache[path] = argb
            self.touchOrderLocked(path)
            while self.cacheOrder.count > self.maxEntries {
                let evicted = self.cacheOrder.removeFirst()
                self.cache.removeValue(forKey: evicted)
            }
            let callbacks: [@MainActor (Int32?) -> Void]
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
                    callback(argb)
                }
            }
        }
        inFlight[path] = InFlightColorRequest(operation: operation, waiters: [waiterId: completion])
        lock.unlock()

        workQueue.addOperation(operation)
        return ImageLoadToken { [weak self] in
            self?.cancelWaiter(path: path, waiterId: waiterId)
        }
    }

    private func touchOrderLocked(_ key: String) {
        if cacheOrder.last == key { return }
        if let idx = cacheOrder.firstIndex(of: key) {
            cacheOrder.remove(at: idx)
        }
        cacheOrder.append(key)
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

    /// Maximum pixel edge decoded when sampling dominant colors from source app icons.
    /// `64×64` (`16 KiB` RGBA) preserves dominant color accuracy while avoiding `4+ MiB` full-size
    /// (`1024×1024`) decodes on every icon.
    public static let sampleMaxPixelSize: Int = 64

    public static func extractFromFile(atPath path: String) -> Int32? {
        let url = URL(fileURLWithPath: path)
        let sourceOptions: [CFString: Any] = [kCGImageSourceShouldCache: false]
        guard let source = CGImageSourceCreateWithURL(url as CFURL, sourceOptions as CFDictionary) else {
            return nil
        }
        let options: [CFString: Any] = [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceShouldCacheImmediately: false,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceThumbnailMaxPixelSize: sampleMaxPixelSize,
        ]
        if let thumbnail = CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary) {
            return extractDominantColorArgb(from: thumbnail)
        }
        guard let cgImage = CGImageSourceCreateImageAtIndex(source, 0, nil) else {
            return nil
        }
        return extractDominantColorArgb(from: cgImage)
    }

    public static func extractDominantColorArgb(from cgImage: CGImage) -> Int32? {
        let width = cgImage.width
        let height = cgImage.height
        guard width > 0, height > 0 else { return nil }

        let bytesPerPixel = 4
        let bytesPerRow = width * bytesPerPixel
        var rawData = Data(count: height * bytesPerRow)
        let drawn: Bool = rawData.withUnsafeMutableBytes { rawBuf in
            guard let baseAddress = rawBuf.baseAddress,
                  let colorSpace = CGColorSpace(name: CGColorSpace.sRGB),
                  let context = CGContext(
                      data: baseAddress,
                      width: width,
                      height: height,
                      bitsPerComponent: 8,
                      bytesPerRow: bytesPerRow,
                      space: colorSpace,
                      bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
                          | CGBitmapInfo.byteOrder32Big.rawValue
                  )
            else {
                return false
            }
            context.draw(cgImage, in: CGRect(x: 0, y: 0, width: width, height: height))
            return true
        }
        guard drawn else { return nil }

        return CrossPasteFFI.extractDominantIconColorFromPixels(
            pixels: rawData,
            width: UInt32(width),
            height: UInt32(height),
            isBgra: false,
            isPremultiplied: true
        ).map { Int32(bitPattern: $0) }
    }
}
