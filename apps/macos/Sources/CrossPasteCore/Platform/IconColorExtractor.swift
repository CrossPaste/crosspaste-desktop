import AppKit
import CoreGraphics
import CrossPasteFFI
import Foundation
import ImageIO

/// macOS cached adapter over shared Rust `crosspaste-ui-core::color` dominant icon color
/// extraction (1:1 port of Kotlin `DesktopIconColorExtractor.kt`).
public final class IconColorExtractor: @unchecked Sendable {
    public static let shared = IconColorExtractor()

    private let lock = NSLock()
    private var cache: [String: Int32?] = [:]
    private var inFlight: [String: [@MainActor (Int32?) -> Void]] = [:]
    private let workQueue = DispatchQueue(
        label: "com.crosspaste.macos.icon-color-extractor",
        qos: .userInitiated,
        attributes: .concurrent
    )

    public init() {}

    public func cachedColorArgb(forPath path: String) -> Int32?? {
        lock.lock()
        defer { lock.unlock() }
        return cache[path]
    }

    public func extractColorArgb(
        forPath path: String,
        completion: @escaping @MainActor (Int32?) -> Void
    ) {
        lock.lock()
        if let existing = cache[path] {
            lock.unlock()
            Task { @MainActor in
                completion(existing)
            }
            return
        }
        if inFlight[path] != nil {
            inFlight[path]?.append(completion)
            lock.unlock()
            return
        }
        inFlight[path] = [completion]
        lock.unlock()

        workQueue.async { [weak self] in
            guard let self else { return }
            let argb = Self.extractFromFile(atPath: path)
            self.lock.lock()
            self.cache[path] = argb
            let callbacks = self.inFlight.removeValue(forKey: path) ?? []
            self.lock.unlock()
            Task { @MainActor in
                for callback in callbacks {
                    callback(argb)
                }
            }
        }
    }

    /// Maximum pixel edge decoded when sampling dominant colors from source app icons.
    /// `64×64` (`16 KiB` RGBA) preserves dominant color accuracy while avoiding `4+ MiB` full-size
    /// (`1024×1024`) decodes on every icon.
    public static let sampleMaxPixelSize: Int = 64

    public static func extractFromFile(atPath path: String) -> Int32? {
        let url = URL(fileURLWithPath: path)
        guard let source = CGImageSourceCreateWithURL(url as CFURL, nil) else {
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
