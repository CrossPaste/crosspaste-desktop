import CoreGraphics
import CrossPasteFFI
import Foundation

/// Image transformation applied during `ImageCache` decode, matching Kotlin desktop's
/// `AppSourceIconTransformer` hierarchy in `~/crosspaste-desktop`.
public enum SourceIconTransform: String, Hashable, Sendable {
    /// No transformation (standard image thumbnails).
    case none
    /// Symmetrically trims transparent padding (`AppSourceIconTrimTransformation`).
    case alphaTrim
    /// Symmetrically trims transparent padding then crops top 12%, bottom 12%, left 0%, right 12%
    /// for clipboard card top-right icons (`AppSourceIconCropTransformation`).
    case sideCardCrop
}

/// Thin macOS `CGImage` adapter over shared Rust `crosspaste-ui-core::color` source-icon alpha-trim
/// and side-card bleed-crop math.
public enum SourceIconCropper {
    public static let alphaThresholdByte: UInt8 = 4
    public static let marginRatio: Float = 0.025
    public static let minTrimRatio: Float = 0.02
    public static let typicalPaddingRatio: Float = 0.075
    public static let cropTop: Float = 0.12
    public static let cropBottom: Float = 0.12
    public static let cropLeft: Float = 0.0
    public static let cropRight: Float = 0.12
    public static let trimOversampleFactor: Float = 2.0

    // MARK: - Request & Display Size Calculation

    public static func sideCardRequestSize(sizePx: Int) -> Int {
        guard sizePx > 0 else { return 1 }
        return Int(CrossPasteFFI.sourceIconSideCardRequestSize(sizePx: UInt32(sizePx)))
    }

    public static func trimRequestSize(sizePx: Int) -> Int {
        guard sizePx > 0 else { return 1 }
        return Int(CrossPasteFFI.sourceIconTrimRequestSize(sizePx: UInt32(sizePx)))
    }

    public static func sideCardDisplaySize(
        imageSize: CGSize,
        titleHeight: CGFloat,
        maxWidth: CGFloat
    ) -> CGSize {
        let size = CrossPasteFFI.sourceIconSideCardDisplaySize(
            imageWidth: Double(imageSize.width),
            imageHeight: Double(imageSize.height),
            titleHeight: Double(titleHeight),
            maxWidth: Double(maxWidth)
        )
        return CGSize(width: size.width, height: size.height)
    }

    // MARK: - CGImage Transformation

    public static func apply(_ transform: SourceIconTransform, to image: CGImage) -> CGImage {
        switch transform {
        case .none:
            return image
        case .alphaTrim:
            return trimTransparentPadding(image)
        case .sideCardCrop:
            return cropForSideCard(image)
        }
    }

    public static func trimTransparentPadding(_ image: CGImage) -> CGImage {
        let width = image.width
        let height = image.height
        guard width >= 4, height >= 4 else { return image }

        guard let pixels = readRGBA8888Pixels(from: image) else { return image }
        let trim = Int(CrossPasteFFI.sourceIconDetectSymmetricTrim(
            pixels: pixels,
            width: UInt32(width),
            height: UInt32(height)
        ))
        guard let rect = trimCropRect(width: width, height: height, trim: trim) else {
            return image
        }
        return materializeCroppedImage(image, rect: rect) ?? image
    }

    public static func cropForSideCard(_ image: CGImage) -> CGImage {
        let width = image.width
        let height = image.height
        guard width >= 4, height >= 4 else { return image }

        let trim: Int
        if let pixels = readRGBA8888Pixels(from: image) {
            trim = Int(CrossPasteFFI.sourceIconDetectSymmetricTrim(
                pixels: pixels,
                width: UInt32(width),
                height: UInt32(height)
            ))
        } else {
            trim = 0
        }

        guard let rect = sideCardCropRect(width: width, height: height, trim: trim) else {
            return image
        }
        return materializeCroppedImage(image, rect: rect) ?? image
    }

    // MARK: - Core Geometry & Alpha Detection

    public static func detectSymmetricTrim(
        rgbaPixels: [UInt8],
        width: Int,
        height: Int
    ) -> Int {
        guard width > 0, height > 0 else { return 0 }
        return Int(CrossPasteFFI.sourceIconDetectSymmetricTrim(
            pixels: Data(rgbaPixels),
            width: UInt32(width),
            height: UInt32(height)
        ))
    }

    public static func trimCropRect(width: Int, height: Int, trim: Int) -> CGRect? {
        guard width >= 4, height >= 4, trim > 0 else { return nil }
        guard let rect = CrossPasteFFI.sourceIconTrimCropRect(
            width: UInt32(width),
            height: UInt32(height),
            trim: UInt32(trim)
        ) else {
            return nil
        }
        return CGRect(
            x: Int(rect.x),
            y: Int(rect.y),
            width: Int(rect.width),
            height: Int(rect.height)
        )
    }

    public static func sideCardCropRect(width: Int, height: Int, trim: Int) -> CGRect? {
        guard width >= 4, height >= 4 else { return nil }
        guard let rect = CrossPasteFFI.sourceIconSideCardCropRect(
            width: UInt32(width),
            height: UInt32(height),
            trim: UInt32(max(0, trim))
        ) else {
            return nil
        }
        return CGRect(
            x: Int(rect.x),
            y: Int(rect.y),
            width: Int(rect.width),
            height: Int(rect.height)
        )
    }

    // MARK: - Private Helpers

    /// Copies only `rect` out of `image` into a tight standalone `CGImage` so the caller does not
    /// retain the larger uncropped backing bitmap (unlike `CGImage.cropping(to:)`), while
    /// preserving supported wide-gamut RGB color spaces (such as Display P3) to prevent gamut
    /// clipping on macOS screenshots and icons.
    public static func materializeCroppedImage(_ image: CGImage, rect: CGRect) -> CGImage? {
        guard let sub = image.cropping(to: rect) else { return nil }
        let w = sub.width
        let h = sub.height
        guard w > 0, h > 0 else { return nil }

        let fallbackSpace = CGColorSpace(name: CGColorSpace.sRGB) ?? CGColorSpaceCreateDeviceRGB()
        let preferredSpace: CGColorSpace = {
            if let sourceSpace = sub.colorSpace,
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
            width: w,
            height: h,
            bitsPerComponent: 8,
            bytesPerRow: 0,
            space: preferredSpace,
            bitmapInfo: bitmapInfo
        ) ?? CGContext(
            data: nil,
            width: w,
            height: h,
            bitsPerComponent: 8,
            bytesPerRow: 0,
            space: fallbackSpace,
            bitmapInfo: bitmapInfo
        )
        guard let ctx else {
            return sub
        }
        ctx.interpolationQuality = .none
        ctx.draw(sub, in: CGRect(x: 0, y: 0, width: w, height: h))
        return ctx.makeImage() ?? sub
    }

    private static func readRGBA8888Pixels(from image: CGImage) -> Data? {
        let width = image.width
        let height = image.height
        guard width > 0, height > 0 else { return nil }
        let bytesPerRow = width * 4
        var buffer = Data(count: bytesPerRow * height)
        let colorSpace = CGColorSpaceCreateDeviceRGB()
        let bitmapInfo = CGImageAlphaInfo.premultipliedLast.rawValue | CGBitmapInfo.byteOrder32Big.rawValue
        let drawn: Bool = buffer.withUnsafeMutableBytes { rawBuf in
            guard let baseAddress = rawBuf.baseAddress,
                  let ctx = CGContext(
                      data: baseAddress,
                      width: width,
                      height: height,
                      bitsPerComponent: 8,
                      bytesPerRow: bytesPerRow,
                      space: colorSpace,
                      bitmapInfo: bitmapInfo
                  )
            else {
                return false
            }
            ctx.interpolationQuality = .none
            ctx.draw(image, in: CGRect(x: 0, y: 0, width: width, height: height))
            return true
        }
        return drawn ? buffer : nil
    }
}
