import AppKit
import CrossPasteFFI
import Foundation
import ImageIO
import SwiftUI

// MARK: - Smart Image Display Strategy (1:1 with SmartImageDisplayStrategy.kt)

/// 1:1 port of Kotlin `SmartImageDisplayStrategy.kt`:
/// - Long screenshots (`height / width > 3.0` and `height > 2000 px`): `fillWidth` + `top` (`TopCenter`)
/// - Similar aspect ratios (`|scaleX - scaleY| / max(scaleX, scaleY) < 0.3`): `crop` + `center`
/// - Very different aspect ratios (`>= 0.3`): `fit` + `center`
public struct SmartImageDisplayStrategy: Equatable, Sendable {
    public enum ContentScaleMode: Equatable, Sendable {
        case fillWidth
        case crop
        case fit
    }

    public struct DisplayResult: Equatable, Sendable {
        public let contentScale: ContentScaleMode
        public let alignment: Alignment

        public init(contentScale: ContentScaleMode, alignment: Alignment = .center) {
            self.contentScale = contentScale
            self.alignment = alignment
        }
    }

    public struct LongScreenshotTopSlicePlan: Equatable, Sendable {
        public let scaledWidth: UInt32
        public let scaledHeight: UInt32
        public let needsScaling: Bool
        public let boundsX: UInt32
        public let boundsY: UInt32
        public let sliceWidth: UInt32
        public let sliceHeight: UInt32
    }

    public struct StaticImageDecodeRequest: Equatable, Sendable {
        public let maxPixelSize: Int
        public let maxCropHeightPx: Int?
    }

    public static let `default` = SmartImageDisplayStrategy()

    /// Unified static card decode cap (2048 px) exported from `crosspaste-ui-core`.
    public static let cardDecodeMaxCap: Int = Int(CrossPasteFFI.smartImageCardDecodeMaxCap())

    /// Minimum target edge (64 px) used when clamping long-screenshot top-slice targets.
    public static let minTopSliceTargetPx: Int = Int(CrossPasteFFI.smartImageMinTopSliceTargetPx())

    /// Upper bound for transient ImageIO thumbnail height before top-slice cropping on macOS.
    /// ImageIO's `CGImageSourceCreateThumbnailAtIndex` decodes the entire scaled thumbnail before
    /// `cropTopSliceIfNeeded` runs (and drops subsampling above ~half source height), so bounding
    /// scaled height to `cardDecodeMaxCap` (2048 px) keeps peak decode footprint low (~8–15 MiB)
    /// even under 4 concurrent decodes while preserving full 2× Retina width on typical long
    /// screenshots (e.g. 1080×4000 → 504×1867 → 504×504).
    public static let macOSMaxTopSliceScaledHeight: UInt32 = UInt32(cardDecodeMaxCap)

    public let longScreenshotThreshold: CGFloat
    public let longScreenshotMinHeight: CGFloat
    public let aspectRatioDifferenceThreshold: CGFloat

    public init(
        longScreenshotThreshold: CGFloat = 3.0,
        longScreenshotMinHeight: CGFloat = 2000.0,
        aspectRatioDifferenceThreshold: CGFloat = 0.3
    ) {
        self.longScreenshotThreshold = longScreenshotThreshold
        self.longScreenshotMinHeight = longScreenshotMinHeight
        self.aspectRatioDifferenceThreshold = aspectRatioDifferenceThreshold
    }

    private var ffiConfig: UiSmartImageStrategyConfig {
        UiSmartImageStrategyConfig(
            longScreenshotThreshold: Double(longScreenshotThreshold),
            longScreenshotMinHeight: Double(longScreenshotMinHeight),
            aspectRatioDifferenceThreshold: Double(aspectRatioDifferenceThreshold)
        )
    }

    public func compute(srcSize: CGSize, dstSize: CGSize) -> DisplayResult {
        let result = CrossPasteFFI.smartImageCompute(
            strategy: ffiConfig,
            srcWidth: Double(srcSize.width),
            srcHeight: Double(srcSize.height),
            dstWidth: Double(dstSize.width),
            dstHeight: Double(dstSize.height)
        )
        let scaleMode: ContentScaleMode = switch result.contentScale {
        case .fillWidth: .fillWidth
        case .crop: .crop
        case .fit: .fit
        }
        let alignment: Alignment = switch result.alignment {
        case .topCenter: .top
        case .center: .center
        }
        return DisplayResult(contentScale: scaleMode, alignment: alignment)
    }

    /// Computes target request dimensions under `compute(srcSize:dstSize:)` (`fillWidth`, `crop`, or `fit`).
    public func computeRequestSize(srcSize: CGSize, dstSize: CGSize) -> CGSize {
        let size = CrossPasteFFI.smartImageComputeRequestSize(
            strategy: ffiConfig,
            srcWidth: Double(srcSize.width),
            srcHeight: Double(srcSize.height),
            dstWidth: Double(dstSize.width),
            dstHeight: Double(dstSize.height)
        )
        return CGSize(width: CGFloat(size.width), height: CGFloat(size.height))
    }

    /// Computes the ImageIO `kCGImageSourceThumbnailMaxPixelSize` needed for sharp Retina display
    /// under `compute(srcSize:dstSize:)`, including long screenshots rendered with `.fillWidth`,
    /// without upscaling past native pixels or exceeding `maxCap` (defaults to Core's 2048 px cap).
    public func computeDecodeMaxPixelSize(
        srcSize: CGSize?,
        targetSizePx: CGSize,
        maxCap: Int = SmartImageDisplayStrategy.cardDecodeMaxCap,
        unknownSourceScale: CGFloat = 1.5,
        unknownSourceMinPx: CGFloat = 512.0
    ) -> Int {
        Int(
            CrossPasteFFI.smartImageComputeDecodeMaxPixelSize(
                strategy: ffiConfig,
                srcWidth: srcSize.map { Double($0.width) },
                srcHeight: srcSize.map { Double($0.height) },
                targetWidthPx: Double(targetSizePx.width),
                targetHeightPx: Double(targetSizePx.height),
                maxCap: UInt32(max(maxCap, 1)),
                unknownSourceScale: Double(unknownSourceScale),
                unknownSourceMinPx: Double(unknownSourceMinPx)
            )
        )
    }

    /// Computes the shared long-screenshot scale + top-slice crop plan from `crosspaste-ui-core`.
    public func computeLongScreenshotTopSlicePlan(
        rawWidth: Int,
        rawHeight: Int,
        orientedWidth: Int,
        orientedHeight: Int,
        isNormalExifOrientation: Bool = true,
        targetWidthPx: Int,
        targetHeightPx: Int,
        maxDimCapPx: Int = SmartImageDisplayStrategy.cardDecodeMaxCap,
        maxScaledHeight: UInt32 = SmartImageDisplayStrategy.macOSMaxTopSliceScaledHeight
    ) -> LongScreenshotTopSlicePlan? {
        guard let rawW = UInt32(exactly: rawWidth),
              let rawH = UInt32(exactly: rawHeight),
              let orientedW = UInt32(exactly: orientedWidth),
              let orientedH = UInt32(exactly: orientedHeight),
              let targetW = UInt32(exactly: targetWidthPx),
              let targetH = UInt32(exactly: targetHeightPx),
              let capPx = UInt32(exactly: maxDimCapPx),
              rawW > 0,
              rawH > 0,
              orientedW > 0,
              orientedH > 0,
              targetW > 0,
              targetH > 0,
              capPx > 0,
              maxScaledHeight > 0
        else {
            return nil
        }
        guard let plan = CrossPasteFFI.smartImageComputeLongScreenshotTopSlicePlan(
            strategy: ffiConfig,
            rawWidth: rawW,
            rawHeight: rawH,
            orientedWidth: orientedW,
            orientedHeight: orientedH,
            isNormalExifOrientation: isNormalExifOrientation,
            targetWidthPx: targetW,
            targetHeightPx: targetH,
            maxDimCapPx: capPx,
            maxScaledHeight: maxScaledHeight
        ) else {
            return nil
        }
        return LongScreenshotTopSlicePlan(
            scaledWidth: plan.scaledWidth,
            scaledHeight: plan.scaledHeight,
            needsScaling: plan.needsScaling,
            boundsX: plan.boundsX,
            boundsY: plan.boundsY,
            sliceWidth: plan.sliceWidth,
            sliceHeight: plan.sliceHeight
        )
    }

    /// Resolves `(maxPixelSize, maxCropHeightPx)` for ImageIO static card decoding.
    ///
    /// For tall `.fillWidth` long screenshots with known oriented pixel dimensions, delegates to
    /// `computeLongScreenshotTopSlicePlan` while bounding the transient ImageIO thumbnail height
    /// by `min(maxTopSliceScaledHeight, maxDecodeCap)` (default 2048 px) so peak decode memory
    /// stays strictly bounded and only the visible top slice (`plan.sliceHeight`) is retained.
    public func resolveStaticDecodeRequest(
        sourcePixelSize: CGSize?,
        containerSize: CGSize,
        displayScale: CGFloat,
        maxDecodeCap: Int = SmartImageDisplayStrategy.cardDecodeMaxCap,
        maxTopSliceScaledHeight: UInt32? = nil
    ) -> StaticImageDecodeRequest {
        let scale = max(displayScale, 1.0)
        let targetPx = CGSize(
            width: containerSize.width * scale,
            height: containerSize.height * scale
        )
        let safeCapU32 = UInt32(clamping: max(maxDecodeCap, 1))
        let effectiveMaxScaledHeight = min(
            maxTopSliceScaledHeight ?? SmartImageDisplayStrategy.macOSMaxTopSliceScaledHeight,
            safeCapU32
        )
        let maxUInt32 = CGFloat(UInt32.max)
        if let src = sourcePixelSize,
           src.width.isFinite,
           src.height.isFinite,
           src.width > 0,
           src.height > 0,
           src.width <= maxUInt32,
           src.height <= maxUInt32,
           targetPx.width.isFinite,
           targetPx.height.isFinite,
           targetPx.width > 0,
           targetPx.height > 0,
           targetPx.width <= maxUInt32,
           targetPx.height <= maxUInt32
        {
            let orientedW = Int(src.width.rounded())
            let orientedH = Int(src.height.rounded())
            let targetW = max(1, Int(ceil(targetPx.width)))
            let targetH = max(1, Int(ceil(targetPx.height)))
            if let plan = computeLongScreenshotTopSlicePlan(
                rawWidth: orientedW,
                rawHeight: orientedH,
                orientedWidth: orientedW,
                orientedHeight: orientedH,
                isNormalExifOrientation: true,
                targetWidthPx: targetW,
                targetHeightPx: targetH,
                maxDimCapPx: maxDecodeCap,
                maxScaledHeight: effectiveMaxScaledHeight
            ) {
                return StaticImageDecodeRequest(
                    maxPixelSize: Int(plan.scaledHeight),
                    maxCropHeightPx: Int(plan.sliceHeight)
                )
            }
        }

        let decodeMaxPx = computeDecodeMaxPixelSize(
            srcSize: sourcePixelSize,
            targetSizePx: targetPx,
            maxCap: maxDecodeCap
        )
        return StaticImageDecodeRequest(
            maxPixelSize: decodeMaxPx,
            maxCropHeightPx: nil
        )
    }

    /// Computes the exact SwiftUI rendered frame size for `bitmapSize` inside `dstSize` under `scaleMode`.
    public func renderedSize(
        forBitmapSize bitmapSize: CGSize,
        in dstSize: CGSize,
        scaleMode: ContentScaleMode
    ) -> CGSize {
        let ffiMode: UiSmartImageContentScale = switch scaleMode {
        case .fillWidth: .fillWidth
        case .crop: .crop
        case .fit: .fit
        }
        let size = CrossPasteFFI.smartImageComputeRenderedSize(
            bitmapWidth: Double(bitmapSize.width),
            bitmapHeight: Double(bitmapSize.height),
            dstWidth: Double(dstSize.width),
            dstHeight: Double(dstSize.height),
            scaleMode: ffiMode
        )
        return CGSize(width: CGFloat(size.width), height: CGFloat(size.height))
    }
}

// MARK: - Transparent Checkerboard Background (1:1 with TransparentBackgroundView.kt)

/// 1:1 port of Kotlin `TransparentBackground` (`TransparentBackgroundView.kt`):
/// `5 pt` checkerboard tiles alternating `#E2E2E2` on `(col + row) % 2 == 0` and `#FFFFFF` otherwise.
/// Uses a single pre-rendered 10×10 pt sRGB tile image so GPU texture tiling renders any card size
/// with zero per-frame CPU path construction.
public struct TransparentBackgroundView: View {
    public static let stepSize: CGFloat = 5
    public static let grayArgb: UInt32 = 0xFFE2_E2E2
    public static let whiteArgb: UInt32 = 0xFFFF_FFFF

    private static let tileImage: NSImage = makeCheckerboardTileImage()

    private static func makeCheckerboardTileImage() -> NSImage {
        let step = Int(stepSize)
        let tileEdge = step * 2 // 10×10 pt repeating 2×2 checkerboard cell
        let colorSpace = CGColorSpace(name: CGColorSpace.sRGB) ?? CGColorSpaceCreateDeviceRGB()
        guard let ctx = CGContext(
            data: nil,
            width: tileEdge,
            height: tileEdge,
            bitsPerComponent: 8,
            bytesPerRow: 0,
            space: colorSpace,
            bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
        ) else {
            return NSImage(size: NSSize(width: tileEdge, height: tileEdge))
        }
        ctx.setAllowsAntialiasing(false)
        ctx.setShouldAntialias(false)

        let white = NSColor(argb: whiteArgb).cgColor
        let gray = NSColor(argb: grayArgb).cgColor

        ctx.setFillColor(white)
        ctx.fill(CGRect(x: 0, y: 0, width: tileEdge, height: tileEdge))

        // CGContext origin is bottom-left: top-left (row 0, col 0) is y = step..<tileEdge,
        // and bottom-right (row 1, col 1) is y = 0..<step.
        ctx.setFillColor(gray)
        ctx.fill([
            CGRect(x: 0, y: step, width: step, height: step),
            CGRect(x: step, y: 0, width: step, height: step),
        ])

        guard let cgImage = ctx.makeImage() else {
            return NSImage(size: NSSize(width: tileEdge, height: tileEdge))
        }
        let image = NSImage(cgImage: cgImage, size: NSSize(width: tileEdge, height: tileEdge))
        image.isTemplate = false
        return image
    }

    public init() {}

    public var body: some View {
        Image(nsImage: Self.tileImage)
            .resizable(resizingMode: .tile)
            .interpolation(.none)
            .allowsHitTesting(false)
    }
}

// MARK: - Header-Only Image Metadata Cache (EXIF Orientation + Per-File Size + Animation Check)

public struct ImageFileMetadata: Equatable, Sendable {
    public let pixelWidth: Int?
    public let pixelHeight: Int?
    public let fileSizeBytes: Int64
    public let frameCount: Int
    public let isAnimated: Bool

    public init(
        pixelWidth: Int?,
        pixelHeight: Int?,
        fileSizeBytes: Int64,
        frameCount: Int,
        isAnimated: Bool
    ) {
        self.pixelWidth = pixelWidth
        self.pixelHeight = pixelHeight
        self.fileSizeBytes = fileSizeBytes
        self.frameCount = frameCount
        self.isAnimated = isAnimated
    }

    public var pixelSize: CGSize? {
        guard let w = pixelWidth, let h = pixelHeight, w > 0, h > 0 else { return nil }
        return CGSize(width: CGFloat(w), height: CGFloat(h))
    }
}

private final class CachedImageMetadataBox: NSObject {
    let metadata: ImageFileMetadata

    init(_ metadata: ImageFileMetadata) {
        self.metadata = metadata
    }
}

/// Off-main-thread header-only metadata reader and cache for image paste cards.
///
/// Uses Apple's ImageIO (`CGImageSourceCopyPropertiesAtIndex` + `CGImageSourceGetCount`) to read
/// EXIF-oriented pixel dimensions for PNG, JPEG, GIF, WebP, BMP, TIFF, HEIC, HEIF, AVIF, PSD, and
/// ICO without decoding pixel buffers, plus per-file byte size and multi-frame animation detection.
public final class ImageMetadataCache: @unchecked Sendable {
    public static let shared = ImageMetadataCache()

    private static let animatedCapableExtensions: Set<String> = [
        "gif", "webp", "apng", "png", "heic", "heif", "heics",
    ]

    private final class InFlightMetadataRequest {
        let operation: BlockOperation
        var hasStarted = false
        var waiters: [UUID: @MainActor (ImageFileMetadata?) -> Void]

        init(operation: BlockOperation, waiters: [UUID: @MainActor (ImageFileMetadata?) -> Void]) {
            self.operation = operation
            self.waiters = waiters
        }
    }

    private let cache = NSCache<NSString, CachedImageMetadataBox>()
    private let lock = NSLock()
    private var inFlight: [String: InFlightMetadataRequest] = [:]
    private let queue: OperationQueue = {
        let q = OperationQueue()
        q.name = "com.crosspaste.macos.image-metadata"
        q.qualityOfService = .userInitiated
        q.maxConcurrentOperationCount = 2
        return q
    }()

    public init(countLimit: Int = 128) {
        cache.countLimit = countLimit
    }

    public func trim() {
        cache.removeAllObjects()
    }

    public func cachedMetadata(forPath path: String) -> ImageFileMetadata? {
        cache.object(forKey: path as NSString)?.metadata
    }

    @discardableResult
    public func loadMetadata(
        forPath path: String,
        completion: @escaping @MainActor (ImageFileMetadata?) -> Void
    ) -> ImageLoadToken? {
        if let cached = cachedMetadata(forPath: path) {
            Task { @MainActor in
                completion(cached)
            }
            return nil
        }

        let waiterId = UUID()
        lock.lock()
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

            let metadata = autoreleasepool { Self.readSync(atPath: path) }
            if let metadata {
                self.cache.setObject(CachedImageMetadataBox(metadata), forKey: path as NSString)
            }
            self.lock.lock()
            let callbacks: [@MainActor (ImageFileMetadata?) -> Void]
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
                    callback(metadata)
                }
            }
        }
        inFlight[path] = InFlightMetadataRequest(operation: operation, waiters: [waiterId: completion])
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

    /// Reads image header dimensions (with EXIF orientation swap for orientations 5..8, matching
    /// Kotlin `DesktopImageHandler.readSize`), per-file byte size, and frame count synchronously.
    public static func readSync(atPath path: String) -> ImageFileMetadata? {
        guard FileManager.default.fileExists(atPath: path) else {
            return nil
        }

        let fileSize: Int64 = {
            guard let attrs = try? FileManager.default.attributesOfItem(atPath: path),
                  let number = attrs[.size] as? NSNumber
            else {
                return 0
            }
            return max(0, number.int64Value)
        }()

        let ext = (path as NSString).pathExtension.lowercased()
        let url = URL(fileURLWithPath: path)
        let sourceOptions: [CFString: Any] = [kCGImageSourceShouldCache: false]

        if let source = CGImageSourceCreateWithURL(url as CFURL, sourceOptions as CFDictionary) {
            let frameCount = CGImageSourceGetCount(source)
            var width: Int?
            var height: Int?

            if frameCount > 0,
               let props = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any]
            {
                let rawWidth = (props[kCGImagePropertyPixelWidth] as? NSNumber)?.intValue
                let rawHeight = (props[kCGImagePropertyPixelHeight] as? NSNumber)?.intValue
                let orientation = Self.extractOrientation(from: props)
                let swaps = (5 ... 8).contains(orientation ?? 1)
                if let w = rawWidth, let h = rawHeight, w > 0, h > 0 {
                    width = swaps ? h : w
                    height = swaps ? w : h
                }
            }

            if ext == "svg", width == nil || height == nil {
                if let svgSize = Self.parseSVGDimensions(atPath: path) {
                    width = svgSize.width
                    height = svgSize.height
                }
                return ImageFileMetadata(
                    pixelWidth: width,
                    pixelHeight: height,
                    fileSizeBytes: fileSize,
                    frameCount: max(frameCount, 1),
                    isAnimated: false
                )
            }

            let isAnimated = frameCount > 1 && animatedCapableExtensions.contains(ext)
            return ImageFileMetadata(
                pixelWidth: width,
                pixelHeight: height,
                fileSizeBytes: fileSize,
                frameCount: frameCount,
                isAnimated: isAnimated
            )
        }

        if ext == "svg" {
            let svgSize = Self.parseSVGDimensions(atPath: path)
            return ImageFileMetadata(
                pixelWidth: svgSize?.width,
                pixelHeight: svgSize?.height,
                fileSizeBytes: fileSize,
                frameCount: 1,
                isAnimated: false
            )
        }

        return ImageFileMetadata(
            pixelWidth: nil,
            pixelHeight: nil,
            fileSizeBytes: fileSize,
            frameCount: 0,
            isAnimated: false
        )
    }

    private static func extractOrientation(from props: [CFString: Any]) -> Int? {
        if let top = (props[kCGImagePropertyOrientation] as? NSNumber)?.intValue {
            return top
        }
        if let tiff = props[kCGImagePropertyTIFFDictionary] as? [CFString: Any],
           let tiffOrientation = (tiff[kCGImagePropertyTIFFOrientation] as? NSNumber)?.intValue
        {
            return tiffOrientation
        }
        return nil
    }

    /// Lightweight `<svg>` root header parser for `width`/`height` or `viewBox` dimensions.
    public static func parseSVGDimensions(atPath path: String) -> (width: Int, height: Int)? {
        guard let handle = FileHandle(forReadingAtPath: path) else { return nil }
        defer { try? handle.close() }
        let headerData = (try? handle.read(upToCount: 4096)) ?? Data()
        guard let text = String(data: headerData, encoding: .utf8) else { return nil }
        return parseSVGDimensions(fromHeader: text)
    }

    public static func parseSVGDimensions(fromHeader text: String) -> (width: Int, height: Int)? {
        CrossPasteFFI.parseSvgDimensions(headerText: text).map { (Int($0.width), Int($0.height)) }
    }
}

// MARK: - Animated Image Frame Decoder & Preview (1:1 with SkiaAnimatedImageView.kt)

/// On-demand ImageIO frame decoder for GIF, animated WebP, APNG, and HEICS sequences.
/// Decodes one frame at a time off the main thread instead of buffering all frames in memory,
/// matching Kotlin `SkiaAnimatedImageView.kt` (`MIN_FRAME_DURATION_MS = 20`).
public final class AnimatedImageFrameDecoder: @unchecked Sendable {
    public static let minFrameDurationMs: Int = 20

    private let source: CGImageSource
    private let decodeLock = NSLock()
    public let frameCount: Int
    public let sourcePixelSize: CGSize
    public let maxPixelSize: Int
    private let frameDelaysMs: [Int]

    public static func clampedFrameDurationMs(_ rawDurationMs: Int?) -> Int {
        Int(CrossPasteFFI.clampMinAnimationFrameDelayMs(rawDelayMs: rawDurationMs.map { Int32(clamping: $0) }))
    }

    public init?(path: String, maxPixelSize: Int) {
        let url = URL(fileURLWithPath: path)
        let sourceOptions: [CFString: Any] = [kCGImageSourceShouldCache: false]
        guard let source = CGImageSourceCreateWithURL(url as CFURL, sourceOptions as CFDictionary) else {
            return nil
        }
        let count = CGImageSourceGetCount(source)
        guard count > 0 else {
            return nil
        }

        self.source = source
        self.frameCount = count
        self.maxPixelSize = max(maxPixelSize, 1)

        var resolvedSize = CGSize.zero
        if let props = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any],
           let rawW = (props[kCGImagePropertyPixelWidth] as? NSNumber)?.doubleValue,
           let rawH = (props[kCGImagePropertyPixelHeight] as? NSNumber)?.doubleValue,
           rawW > 0,
           rawH > 0
        {
            let orientation = (props[kCGImagePropertyOrientation] as? NSNumber)?.intValue ?? 1
            if (5 ... 8).contains(orientation) {
                resolvedSize = CGSize(width: rawH, height: rawW)
            } else {
                resolvedSize = CGSize(width: rawW, height: rawH)
            }
        }
        self.sourcePixelSize = resolvedSize

        var delays: [Int] = []
        delays.reserveCapacity(count)
        for idx in 0 ..< count {
            delays.append(Self.extractFrameDelayMs(source: source, index: idx))
        }
        self.frameDelaysMs = delays
    }

    public func frameDelayMs(at index: Int) -> Int {
        guard index >= 0, index < frameDelaysMs.count else {
            return Self.minFrameDurationMs
        }
        return frameDelaysMs[index]
    }

    public func decodeFrame(at index: Int) -> NSImage? {
        guard index >= 0, index < frameCount else { return nil }
        decodeLock.lock()
        defer { decodeLock.unlock() }
        let options: [CFString: Any] = [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceShouldCacheImmediately: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceThumbnailMaxPixelSize: maxPixelSize,
        ]
        if let cgImage = CGImageSourceCreateThumbnailAtIndex(source, index, options as CFDictionary) {
            return NSImage(cgImage: cgImage, size: NSSize(width: cgImage.width, height: cgImage.height))
        }
        if let cgImage = CGImageSourceCreateImageAtIndex(source, index, nil) {
            return NSImage(cgImage: cgImage, size: NSSize(width: cgImage.width, height: cgImage.height))
        }
        return nil
    }

    private static func extractFrameDelayMs(source: CGImageSource, index: Int) -> Int {
        guard let props = CGImageSourceCopyPropertiesAtIndex(source, index, nil) as? [CFString: Any] else {
            return minFrameDurationMs
        }

        func delayFrom(
            dictKey: CFString,
            unclampedKey: CFString,
            clampedKey: CFString
        ) -> Double? {
            guard let dict = props[dictKey] as? [CFString: Any] else { return nil }
            if let unclamped = (dict[unclampedKey] as? NSNumber)?.doubleValue,
               unclamped.isFinite,
               unclamped >= 0
            {
                return unclamped
            }
            if let clamped = (dict[clampedKey] as? NSNumber)?.doubleValue,
               clamped.isFinite,
               clamped >= 0
            {
                return clamped
            }
            return nil
        }

        let delaySeconds =
            delayFrom(
                dictKey: kCGImagePropertyGIFDictionary,
                unclampedKey: kCGImagePropertyGIFUnclampedDelayTime,
                clampedKey: kCGImagePropertyGIFDelayTime
            )
            ?? delayFrom(
                dictKey: kCGImagePropertyWebPDictionary,
                unclampedKey: kCGImagePropertyWebPUnclampedDelayTime,
                clampedKey: kCGImagePropertyWebPDelayTime
            )
            ?? delayFrom(
                dictKey: kCGImagePropertyPNGDictionary,
                unclampedKey: kCGImagePropertyAPNGUnclampedDelayTime,
                clampedKey: kCGImagePropertyAPNGDelayTime
            )
            ?? delayFrom(
                dictKey: kCGImagePropertyHEICSDictionary,
                unclampedKey: kCGImagePropertyHEICSUnclampedDelayTime,
                clampedKey: kCGImagePropertyHEICSDelayTime
            )

        guard let delaySeconds else {
            return minFrameDurationMs
        }
        return clampedFrameDurationMs(Int((delaySeconds * 1000.0).rounded()))
    }
}

// MARK: - Shared Smart-Scaled Image View & Broken Placeholder

/// Renders a decoded `NSImage` with Kotlin `SmartImageDisplayStrategy` scaling and alignment,
/// clipped strictly to `containerSize` (no inner padding).
public struct SmartScaledImageView: View {
    public let image: NSImage
    public let sourcePixelSize: CGSize?
    public let containerSize: CGSize
    public let strategy: SmartImageDisplayStrategy

    public init(
        image: NSImage,
        sourcePixelSize: CGSize?,
        containerSize: CGSize,
        strategy: SmartImageDisplayStrategy = .default
    ) {
        self.image = image
        self.sourcePixelSize = sourcePixelSize
        self.containerSize = containerSize
        self.strategy = strategy
    }

    public var body: some View {
        let decisionSize = (sourcePixelSize.flatMap { ($0.width > 0 && $0.height > 0) ? $0 : nil }) ?? image.size
        let displayResult = strategy.compute(srcSize: decisionSize, dstSize: containerSize)
        let rendered = strategy.renderedSize(
            forBitmapSize: image.size,
            in: containerSize,
            scaleMode: displayResult.contentScale
        )

        Image(nsImage: image)
            .resizable()
            .interpolation(.high)
            .frame(width: rendered.width, height: rendered.height)
            .frame(width: containerSize.width, height: containerSize.height, alignment: displayResult.alignment)
            .clipped()
    }
}

/// 1:1 port of Kotlin `StaticBrokenIcon` / `SkiaAnimatedImageView.BrokenIcon`:
/// `MaterialSymbols.Rounded.Broken_image` (`144 pt` capped gracefully for compact heights), tinted `onBackground`.
public struct BrokenImagePlaceholderView: View {
    public let contentHeight: CGFloat

    @Environment(\.crossPasteTheme) private var theme

    public init(contentHeight: CGFloat) {
        self.contentHeight = contentHeight
    }

    public var body: some View {
        let iconSize = max(24, min(CrossPasteUISize.gigantic, contentHeight * 0.75))
        CrossPasteIconView(.brokenImage, size: iconSize)
            .foregroundStyle(theme.onBackground)
    }
}

// MARK: - Static & Animated Side Preview Views

/// 1:1 port of Kotlin `StaticImageSidePreview.kt`:
/// - Decodes via `ImageCache` at `SmartImageDisplayStrategy` Retina pixel size
/// - Shows centered `ProgressView` while loading, `BrokenImagePlaceholderView` on failure
/// - Renders `TransparentBackgroundView` behind the smart-scaled image when loaded
public struct StaticImageSidePreviewView: View {
    public let path: String
    public let sourcePixelSize: CGSize?
    public let containerSize: CGSize
    public let displayScale: CGFloat
    public let strategy: SmartImageDisplayStrategy
    public let maxDecodeCap: Int
    public let onImageResolved: ((NSImage) -> Void)?

    /// Cache-backed refresh token paired with a non-observable `VisibleImageBox` so visible cards
    /// survive shared-cache eviction without re-decoding and off-screen cards release bitmaps in
    /// `.onDisappear` with zero SwiftUI `@State` mutations.
    @State private var loadRevision: UInt64 = 0
    @State private var failedTaskKey: String?
    @State private var visibleImageBox = VisibleImageBox()

    public init(
        path: String,
        sourcePixelSize: CGSize?,
        containerSize: CGSize,
        displayScale: CGFloat,
        strategy: SmartImageDisplayStrategy = .default,
        maxDecodeCap: Int = SmartImageDisplayStrategy.cardDecodeMaxCap,
        onImageResolved: ((NSImage) -> Void)? = nil
    ) {
        self.path = path
        self.sourcePixelSize = sourcePixelSize
        self.containerSize = containerSize
        self.displayScale = displayScale
        self.strategy = strategy
        self.maxDecodeCap = maxDecodeCap
        self.onImageResolved = onImageResolved
    }

    private var decodeRequest: SmartImageDisplayStrategy.StaticImageDecodeRequest {
        strategy.resolveStaticDecodeRequest(
            sourcePixelSize: sourcePixelSize,
            containerSize: containerSize,
            displayScale: displayScale,
            maxDecodeCap: maxDecodeCap
        )
    }

    @ViewBuilder
    private func loadedContent(_ image: NSImage) -> some View {
        ZStack {
            TransparentBackgroundView()
            SmartScaledImageView(
                image: image,
                sourcePixelSize: sourcePixelSize,
                containerSize: containerSize,
                strategy: strategy
            )
        }
        .frame(width: containerSize.width, height: containerSize.height)
        .clipped()
    }

    public var body: some View {
        let _ = loadRevision
        let currentDecode = decodeRequest
        let requestedPixels = currentDecode.maxPixelSize
        let requestedCropHeight = currentDecode.maxCropHeightPx
        let taskKey = "\(path)#\(requestedPixels)#\(requestedCropHeight ?? 0)"
        let resolved = ImageCache.shared.cachedImage(
            forPath: path,
            maxPixelSize: requestedPixels,
            maxCropHeightPx: requestedCropHeight
        ) ?? visibleImageBox.image(forKey: taskKey)

        ZStack {
            if let resolved {
                let _ = {
                    if visibleImageBox.isVisible {
                        visibleImageBox.storeIfVisible(resolved, forKey: taskKey)
                        onImageResolved?(resolved)
                    }
                }()
                loadedContent(resolved)
            } else {
                let _ = visibleImageBox.clearImage()
                Group {
                    if failedTaskKey == taskKey {
                        BrokenImagePlaceholderView(contentHeight: containerSize.height)
                            .frame(width: containerSize.width, height: containerSize.height)
                    } else {
                        ProgressView()
                            .controlSize(.regular)
                            .frame(width: containerSize.width, height: containerSize.height)
                    }
                }
                .task(id: taskKey) {
                    guard !visibleImageBox.isDisappeared else { return }
                    if let cached = ImageCache.shared.cachedImage(
                        forPath: path,
                        maxPixelSize: requestedPixels,
                        maxCropHeightPx: requestedCropHeight
                    ) {
                        visibleImageBox.storeIfVisible(cached, forKey: taskKey)
                        if visibleImageBox.isVisible {
                            onImageResolved?(cached)
                        }
                        loadRevision &+= 1
                        return
                    }
                    let expectedPath = path
                    let expectedSize = requestedPixels
                    let expectedCropHeight = requestedCropHeight
                    let image = await ImageCache.shared.loadImage(
                        path: expectedPath,
                        maxPixelSize: expectedSize,
                        maxCropHeightPx: expectedCropHeight
                    )
                    guard !Task.isCancelled,
                          !visibleImageBox.isDisappeared,
                          path == expectedPath,
                          decodeRequest.maxPixelSize == expectedSize,
                          decodeRequest.maxCropHeightPx == expectedCropHeight
                    else {
                        return
                    }
                    if let image {
                        visibleImageBox.storeIfVisible(image, forKey: taskKey)
                        if visibleImageBox.isVisible {
                            onImageResolved?(image)
                        }
                        if failedTaskKey == taskKey {
                            failedTaskKey = nil
                        }
                        loadRevision &+= 1
                    } else {
                        failedTaskKey = taskKey
                    }
                }
            }
        }
        .onAppear {
            let cached = ImageCache.shared.cachedImage(
                forPath: path,
                maxPixelSize: requestedPixels,
                maxCropHeightPx: requestedCropHeight
            )
            visibleImageBox.markVisible(image: cached, forKey: taskKey)
            if let cached {
                onImageResolved?(cached)
            }
        }
        .onDisappear {
            visibleImageBox.markDisappeared()
        }
    }
}

/// 1:1 port of Kotlin `AnimatedImageSidePreview.kt` + `SkiaAnimatedImageView.kt`:
/// - Plays GIF, animated WebP, APNG, and HEICS sequences frame-by-frame off the main thread
/// - Renders `TransparentBackgroundView` + `SmartImageDisplayStrategy` scaling/alignment
/// - Suspends frame loop completely when `isPlaying == false` (search panel hidden) or Reduce Motion is on
public struct AnimatedImageSidePreviewView: View {
    private enum FrameState {
        case loading
        case failed
        case ready(NSImage)
    }

    private struct PlaybackTaskKey: Equatable {
        let path: String
        let maxPixelSize: Int
        let shouldPlay: Bool
        let decoderGeneration: UInt64
    }

    public let path: String
    public let sourcePixelSize: CGSize?
    public let containerSize: CGSize
    public let displayScale: CGFloat
    public let isPlaying: Bool
    public let strategy: SmartImageDisplayStrategy
    public let onFrameResolved: ((NSImage) -> Void)?

    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var frameState: FrameState = .loading
    @State private var decoder: AnimatedImageFrameDecoder?
    @State private var decoderGeneration: UInt64 = 0
    @State private var currentFrameIndex: Int = 0

    public init(
        path: String,
        sourcePixelSize: CGSize?,
        containerSize: CGSize,
        displayScale: CGFloat,
        isPlaying: Bool,
        strategy: SmartImageDisplayStrategy = .default,
        onFrameResolved: ((NSImage) -> Void)? = nil
    ) {
        self.path = path
        self.sourcePixelSize = sourcePixelSize
        self.containerSize = containerSize
        self.displayScale = displayScale
        self.isPlaying = isPlaying
        self.strategy = strategy
        self.onFrameResolved = onFrameResolved
    }

    private var maxPixelSize: Int {
        let scale = max(displayScale, 1.0)
        let targetPx = CGSize(width: containerSize.width * scale, height: containerSize.height * scale)
        return strategy.computeDecodeMaxPixelSize(srcSize: sourcePixelSize, targetSizePx: targetPx)
    }

    private var shouldAnimate: Bool {
        isPlaying && !reduceMotion
    }

    public var body: some View {
        let requestedPixels = maxPixelSize
        ZStack {
            switch frameState {
            case .loading:
                ProgressView()
                    .controlSize(.regular)
            case .failed:
                BrokenImagePlaceholderView(contentHeight: containerSize.height)
            case let .ready(frameImage):
                let effectiveSourceSize = sourcePixelSize
                    ?? (decoder.flatMap { ($0.sourcePixelSize.width > 0 && $0.sourcePixelSize.height > 0) ? $0.sourcePixelSize : nil })
                TransparentBackgroundView()
                SmartScaledImageView(
                    image: frameImage,
                    sourcePixelSize: effectiveSourceSize,
                    containerSize: containerSize,
                    strategy: strategy
                )
            }
        }
        .frame(width: containerSize.width, height: containerSize.height)
        .clipped()
        .task(id: "\(path)#\(requestedPixels)") {
            frameState = .loading
            decoder = nil
            currentFrameIndex = 0
            let targetPath = path
            let targetPixels = requestedPixels

            let loaded: (AnimatedImageFrameDecoder, NSImage)? = await Task.detached(priority: .userInitiated) {
                autoreleasepool {
                    guard let decoded = AnimatedImageFrameDecoder(path: targetPath, maxPixelSize: targetPixels),
                          let firstFrame = decoded.decodeFrame(at: 0)
                    else {
                        return nil
                    }
                    return (decoded, firstFrame)
                }
            }.value

            guard !Task.isCancelled else { return }
            guard let (resolvedDecoder, firstFrame) = loaded else {
                frameState = .failed
                return
            }
            decoder = resolvedDecoder
            decoderGeneration &+= 1
            currentFrameIndex = 0
            frameState = .ready(firstFrame)
            onFrameResolved?(firstFrame)
        }
        .task(
            id: PlaybackTaskKey(
                path: path,
                maxPixelSize: requestedPixels,
                shouldPlay: shouldAnimate,
                decoderGeneration: decoderGeneration
            )
        ) {
            guard shouldAnimate, let activeDecoder = decoder, activeDecoder.frameCount > 1 else {
                return
            }

            var frameIndex = currentFrameIndex
            while !Task.isCancelled {
                let delayMs = activeDecoder.frameDelayMs(at: frameIndex)
                let delayNs = UInt64(max(delayMs, AnimatedImageFrameDecoder.minFrameDurationMs)) * 1_000_000
                do {
                    try await Task.sleep(nanoseconds: delayNs)
                } catch {
                    break
                }
                if Task.isCancelled { break }

                let nextIndex = (frameIndex + 1) % activeDecoder.frameCount
                let nextFrame: NSImage? = await Task.detached(priority: .userInitiated) {
                    activeDecoder.decodeFrame(at: nextIndex)
                }.value

                if Task.isCancelled { break }
                if let nextFrame {
                    frameIndex = nextIndex
                    currentFrameIndex = nextIndex
                    frameState = .ready(nextFrame)
                }
            }
        }
        .onDisappear {
            frameState = .loading
            decoder = nil
        }
    }
}

// MARK: - Centered Flow Layout & Image Info Labels (1:1 with ImageSidePreviewView.kt)

/// SwiftUI `Layout` matching Compose `FlowRow(horizontalArrangement = Arrangement.spacedBy(h, Alignment.CenterHorizontally), verticalArrangement = Arrangement.spacedBy(v))`.
public struct CenteredFlowLayout: Layout {
    public let horizontalSpacing: CGFloat
    public let verticalSpacing: CGFloat

    public init(horizontalSpacing: CGFloat = CrossPasteUISize.tiny3X, verticalSpacing: CGFloat = CrossPasteUISize.tiny3X) {
        self.horizontalSpacing = horizontalSpacing
        self.verticalSpacing = verticalSpacing
    }

    private struct Row {
        var indices: [Int] = []
        var sizes: [CGSize] = []
        var width: CGFloat = 0
        var height: CGFloat = 0
    }

    private func computeRows(maxWidth: CGFloat, subviews: Subviews) -> [Row] {
        guard !subviews.isEmpty else { return [] }
        let limitWidth = maxWidth.isFinite && maxWidth > 0 ? maxWidth : .greatestFiniteMagnitude
        var rows: [Row] = []
        var current = Row()

        for index in subviews.indices {
            let size = subviews[index].sizeThatFits(ProposedViewSize(width: limitWidth, height: nil))
            let addedWidth = current.indices.isEmpty ? size.width : (current.width + horizontalSpacing + size.width)
            if !current.indices.isEmpty && addedWidth > limitWidth {
                rows.append(current)
                current = Row(indices: [index], sizes: [size], width: size.width, height: size.height)
            } else {
                current.indices.append(index)
                current.sizes.append(size)
                current.width = addedWidth
                current.height = max(current.height, size.height)
            }
        }
        if !current.indices.isEmpty {
            rows.append(current)
        }
        return rows
    }

    public func sizeThatFits(
        proposal: ProposedViewSize,
        subviews: Subviews,
        cache: inout ()
    ) -> CGSize {
        let rows = computeRows(maxWidth: proposal.width ?? .greatestFiniteMagnitude, subviews: subviews)
        guard !rows.isEmpty else { return .zero }
        let maxRowWidth = rows.map(\.width).max() ?? 0
        let totalHeight = rows.reduce(0) { $0 + $1.height }
            + CGFloat(max(0, rows.count - 1)) * verticalSpacing
        let resolvedWidth = proposal.width.map { min($0, maxRowWidth) } ?? maxRowWidth
        return CGSize(width: max(resolvedWidth, maxRowWidth), height: totalHeight)
    }

    public func placeSubviews(
        in bounds: CGRect,
        proposal: ProposedViewSize,
        subviews: Subviews,
        cache: inout ()
    ) {
        let rows = computeRows(maxWidth: bounds.width, subviews: subviews)
        var y = bounds.minY
        for row in rows {
            var x = bounds.minX + max(0, (bounds.width - row.width) / 2.0)
            for (idx, subviewIndex) in row.indices.enumerated() {
                let size = row.sizes[idx]
                let itemY = y + (row.height - size.height) / 2.0
                subviews[subviewIndex].place(
                    at: CGPoint(x: x, y: itemY),
                    anchor: .topLeading,
                    proposal: ProposedViewSize(size)
                )
                x += size.width + horizontalSpacing
            }
            y += row.height + verticalSpacing
        }
    }
}

/// 1:1 port of Kotlin `ImageInfoLabel.kt` + `AppUIFont.imageResolutionTextStyle`.
public struct ImageInfoLabelView: View {
    public let text: String

    @Environment(\.crossPasteTheme) private var theme

    public init(text: String) {
        self.text = text
    }

    public var body: some View {
        Text(text)
            .font(theme.font(size: 12, weight: .medium))
            .tracking(0.5)
            .foregroundStyle(Color.white.opacity(0.9))
            .lineLimit(1)
            .truncationMode(.tail)
            .padding(.horizontal, CrossPasteUISize.tiny)
            .padding(.vertical, CrossPasteUISize.tiny3X)
            .background(Color.black.opacity(0.5))
            .clipShape(RoundedRectangle(cornerRadius: CrossPasteUISize.tiny2X, style: .continuous))
    }
}

/// 1:1 port of Kotlin `ImageInfoLabels` (`ImageSidePreviewView.kt`):
/// bottom-center column with optional external folder pill above a centered `FlowRow`
/// of format (`PNG`), resolution (`1920 × 1080`), and file size (`1.5 MB`).
public struct ImageInfoLabelsView: View {
    public let externalFolderLabel: String?
    public let fileFormat: String?
    public let pixelWidth: Int?
    public let pixelHeight: Int?
    public let fileSizeBytes: Int64

    public init(
        externalFolderLabel: String?,
        fileFormat: String?,
        pixelWidth: Int?,
        pixelHeight: Int?,
        fileSizeBytes: Int64
    ) {
        self.externalFolderLabel = externalFolderLabel
        self.fileFormat = fileFormat
        self.pixelWidth = pixelWidth
        self.pixelHeight = pixelHeight
        self.fileSizeBytes = fileSizeBytes
    }

    public static func formatLabel(from format: String?) -> String? {
        CrossPasteFFI.imageFormatLabel(rawExtension: format)
    }

    public static func resolutionLabel(width: Int?, height: Int?) -> String? {
        CrossPasteFFI.imageResolutionLabel(
            width: width.map { Int32(clamping: $0) },
            height: height.map { Int32(clamping: $0) }
        )
    }

    public static func fileSizeLabel(bytes: Int64) -> String? {
        CrossPasteFFI.imageFileSizeLabel(bytes: bytes)
    }

    public var body: some View {
        let formatChip = Self.formatLabel(from: fileFormat)
        let resolutionChip = Self.resolutionLabel(width: pixelWidth, height: pixelHeight)
        let sizeChip = Self.fileSizeLabel(bytes: fileSizeBytes)
        let chips = [formatChip, resolutionChip, sizeChip].compactMap { $0 }

        if externalFolderLabel != nil || !chips.isEmpty {
            VStack(spacing: CrossPasteUISize.tiny3X) {
                if let folder = externalFolderLabel, !folder.isEmpty {
                    ImageInfoLabelView(text: folder)
                }
                if !chips.isEmpty {
                    CenteredFlowLayout(
                        horizontalSpacing: CrossPasteUISize.tiny3X,
                        verticalSpacing: CrossPasteUISize.tiny3X
                    ) {
                        ForEach(Array(chips.enumerated()), id: \.offset) { _, chip in
                            ImageInfoLabelView(text: chip)
                        }
                    }
                }
            }
            .padding(.horizontal, CrossPasteUISize.tiny)
            .padding(.bottom, CrossPasteUISize.small2X)
        }
    }
}

/// 1:1 port of Kotlin `ImageCountBadge` / Material 3 `Badge` (`ImageSidePreviewView.kt`, `FilesSidePreviewView.kt`):
/// `error` container with `onError` label, capped at `"99+"`, placed top-trailing with `16 pt` inset.
public struct ImageCountBadgeView: View {
    public let count: UInt32

    @Environment(\.crossPasteTheme) private var theme

    public init(count: UInt32) {
        self.count = count
    }

    public static func formattedLabel(for count: UInt32) -> String {
        CrossPasteFFI.countBadgeLabel(count: count)
    }

    public var body: some View {
        if count > 1 {
            Text(Self.formattedLabel(for: count))
                .font(theme.font(size: 11, weight: .medium))
                .foregroundStyle(theme.onError)
                .padding(.horizontal, 6)
                .padding(.vertical, 2)
                .frame(minWidth: 16, minHeight: 16)
                .background(theme.error)
                .clipShape(Capsule())
        }
    }
}
