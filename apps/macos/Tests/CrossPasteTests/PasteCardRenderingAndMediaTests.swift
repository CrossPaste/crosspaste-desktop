import AppKit
import CrossPasteCore
import CrossPasteFFI
import Foundation
import SwiftUI
import XCTest

final class PasteCardRenderingAndMediaTests: XCTestCase {
    func testColorFormattingExtractsArgbComponentsAndHex() {
        let orangeOpaque = Int32(bitPattern: 0xFFFF_8000)
        let components = ColorFormatting.components(fromArgb: orangeOpaque)
        XCTAssertEqual(components.alpha, 1.0, accuracy: 0.001)
        XCTAssertEqual(components.red, 1.0, accuracy: 0.001)
        XCTAssertEqual(components.green, 128.0 / 255.0, accuracy: 0.001)
        XCTAssertEqual(components.blue, 0.0, accuracy: 0.001)
        XCTAssertEqual(ColorFormatting.hexString(fromArgb: orangeOpaque), "#FF8000")

        let translucent = Int32(bitPattern: 0x8012_3456)
        XCTAssertEqual(ColorFormatting.hexString(fromArgb: translucent), "#80123456")
    }

    func testIconColorExtractorDeterministicAndEnhancesColor() throws {
        // Render a solid saturated blue 16x16 CGImage and verify deterministic extraction.
        let width = 16
        let height = 16
        var pixels = [UInt8](repeating: 0, count: width * height * 4)
        for i in stride(from: 0, to: pixels.count, by: 4) {
            pixels[i] = 40      // R
            pixels[i + 1] = 100 // G
            pixels[i + 2] = 200 // B
            pixels[i + 3] = 255 // A
        }
        let colorSpace = CGColorSpaceCreateDeviceRGB()
        guard let ctx = CGContext(
            data: &pixels,
            width: width,
            height: height,
            bitsPerComponent: 8,
            bytesPerRow: width * 4,
            space: colorSpace,
            bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue | CGBitmapInfo.byteOrder32Big.rawValue
        ), let cgImage = ctx.makeImage() else {
            XCTFail("failed to construct test CGImage")
            return
        }

        let first = IconColorExtractor.extractDominantColorArgb(from: cgImage)
        let second = IconColorExtractor.extractDominantColorArgb(from: cgImage)
        XCTAssertNotNil(first)
        XCTAssertEqual(first, second)
        if let argb = first {
            let comps = ColorFormatting.components(fromArgb: argb)
            // Blue channel should remain dominant after HSV enhancement.
            XCTAssertGreaterThan(comps.blue, comps.red)
            XCTAssertGreaterThan(comps.blue, comps.green)
        }
    }

    @MainActor
    func testPasteCardRowViewRendersRoundedCornersAndSquareBounds() throws {
        _ = NSApplication.shared
        let metrics = SearchWindowMetrics(searchWindowHeight: SearchWindowMetrics.defaultHeight)
        XCTAssertEqual(metrics.cardSize, 252)

        var card = makeTestCard(id: 1, preview: "#FF0000")
        card.kind = .color
        card.colorArgb = Int32(bitPattern: 0xFFFF_0000)
        card.title = "Color"

        let view = PasteCardRowView(
            card: card,
            index: 0,
            metrics: metrics,
            isSelected: false,
            showTop9: false,
            relativeTime: "1m ago",
            tags: [],
            onSelect: {},
            onDoubleTap: {},
            onCopy: {},
            onPaste: { _ in },
            onOpenDetail: {},
            onToggleTag: { _ in },
            onDelete: {}
        )

        let size = NSSize(width: metrics.cardSize, height: metrics.cardSize)
        let window = NSWindow(
            contentRect: NSRect(origin: NSPoint(x: -2000, y: -2000), size: size),
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        window.isOpaque = false
        window.backgroundColor = .clear

        let hosting = NSHostingView(rootView: view)
        hosting.frame = NSRect(origin: .zero, size: size)
        window.contentView = hosting
        window.layoutIfNeeded()
        hosting.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.05))

        XCTAssertEqual(hosting.fittingSize.width, metrics.cardSize, accuracy: 0.5)
        XCTAssertEqual(hosting.fittingSize.height, metrics.cardSize, accuracy: 0.5)

        guard let rep = hosting.bitmapImageRepForCachingDisplay(in: hosting.bounds) else {
            XCTFail("Failed to allocate bitmap image rep")
            return
        }
        hosting.cacheDisplay(in: hosting.bounds, to: rep)

        let maxX = rep.pixelsWide - 1
        let maxY = rep.pixelsHigh - 1
        // All four outer corner pixels must be transparent (clipped by the 10pt corner radius),
        // while the interior remains opaque.
        let topLeftAlpha: CGFloat = rep.colorAt(x: 0, y: 0)?.alphaComponent ?? 1.0
        let topRightAlpha: CGFloat = rep.colorAt(x: maxX, y: 0)?.alphaComponent ?? 1.0
        let bottomLeftAlpha: CGFloat = rep.colorAt(x: 0, y: maxY)?.alphaComponent ?? 1.0
        let bottomRightAlpha: CGFloat = rep.colorAt(x: maxX, y: maxY)?.alphaComponent ?? 1.0
        let cornerAlphas: [CGFloat] = [topLeftAlpha, topRightAlpha, bottomLeftAlpha, bottomRightAlpha]
        for (idx, alpha) in cornerAlphas.enumerated() {
            XCTAssertLessThan(alpha, 0.25, "Corner \(idx) should be clipped transparent, got alpha \(alpha)")
        }

        let centerAlpha: CGFloat = rep.colorAt(x: rep.pixelsWide / 2, y: rep.pixelsHigh / 2)?.alphaComponent ?? 0.0
        XCTAssertGreaterThan(centerAlpha, 0.9)
    }

    @MainActor
    func testPasteCardRowViewScalesTitleAndTimeInkHeightWithSearchWindowHeight() throws {
        _ = NSApplication.shared

        func measureHeaderTextInkSpanPt(searchWindowHeight: CGFloat) -> CGFloat? {
            let metrics = SearchWindowMetrics(searchWindowHeight: searchWindowHeight)
            var card = makeTestCard(id: 99, preview: "#112233")
            card.kind = .color
            card.colorArgb = Int32(bitPattern: 0xFF11_2233)
            card.title = "MMMM"

            let view = PasteCardRowView(
                card: card,
                index: 0,
                metrics: metrics,
                isSelected: false,
                showTop9: false,
                relativeTime: "88m ago",
                tags: [],
                onSelect: {},
                onDoubleTap: {},
                onCopy: {},
                onPaste: { _ in },
                onOpenDetail: {},
                onToggleTag: { _ in },
                onDelete: {}
            )

            let size = NSSize(width: metrics.cardSize, height: metrics.cardSize)
            let window = NSWindow(
                contentRect: NSRect(origin: NSPoint(x: -2000, y: -2000), size: size),
                styleMask: [.borderless],
                backing: .buffered,
                defer: false
            )
            window.appearance = NSAppearance(named: .aqua)
            window.isOpaque = false
            window.backgroundColor = .clear

            let hosting = NSHostingView(rootView: view)
            hosting.frame = NSRect(origin: .zero, size: size)
            window.contentView = hosting
            window.layoutIfNeeded()
            hosting.layoutSubtreeIfNeeded()
            RunLoop.main.run(until: Date().addingTimeInterval(0.05))

            guard let rep = hosting.bitmapImageRepForCachingDisplay(in: hosting.bounds) else {
                return nil
            }
            hosting.cacheDisplay(in: hosting.bounds, to: rep)

            let scaleX = CGFloat(rep.pixelsWide) / size.width
            let scaleY = CGFloat(rep.pixelsHigh) / size.height
            let headerMaxPy = min(rep.pixelsHigh - 1, Int((metrics.cardTitleHeight * scaleY).rounded(.down)))
            let bgX = Int((12.0 * scaleX).rounded())
            let bgY = max(2, Int((4.0 * scaleY).rounded()))
            guard let bg = rep.colorAt(x: bgX, y: bgY)?.usingColorSpace(.sRGB) else {
                return nil
            }

            let minScanX = Int((16.0 * scaleX).rounded())
            let maxScanX = min(rep.pixelsWide - 1, Int((metrics.cardSize * 0.50 * scaleX).rounded()))
            var minInkY = Int.max
            var maxInkY = Int.min
            for y in 2..<headerMaxPy {
                for x in minScanX..<maxScanX {
                    guard let c = rep.colorAt(x: x, y: y)?.usingColorSpace(.sRGB) else { continue }
                    let diff = abs(c.redComponent - bg.redComponent)
                        + abs(c.greenComponent - bg.greenComponent)
                        + abs(c.blueComponent - bg.blueComponent)
                    if diff > 0.25 {
                        minInkY = min(minInkY, y)
                        maxInkY = max(maxInkY, y)
                    }
                }
            }
            guard maxInkY > minInkY else { return nil }
            return CGFloat(maxInkY - minInkY + 1) / scaleY
        }

        let defaultSpan = try XCTUnwrap(measureHeaderTextInkSpanPt(searchWindowHeight: SearchWindowMetrics.defaultHeight))
        let tallSpan = try XCTUnwrap(measureHeaderTextInkSpanPt(searchWindowHeight: SearchWindowMetrics.maxHeight))
        XCTAssertGreaterThan(
            tallSpan,
            defaultSpan * 1.25,
            "Tall search window (\(tallSpan)pt) should render title+time ink proportionally larger than default (\(defaultSpan)pt)"
        )
    }

    // MARK: - SourceIconCropper (Kotlin AppSourceIconAlphaTrim / Crop / Trim parity)

    func testSourceIconCropperRequestSizesMatchKotlinFormulas() {
        // Kotlin AppSourceIconCropTransformation.requestSize(sizePx):
        // trimFactor = 1f - 2f * 0.075f = 0.85f
        // cropFactor = 1f - 0.12f - 0.12f = 0.76f
        // (sizePx / (0.85f * 0.76f)).roundToInt()
        XCTAssertEqual(SourceIconCropper.sideCardRequestSize(sizePx: 60), 93)
        XCTAssertEqual(SourceIconCropper.sideCardRequestSize(sizePx: 120), 186)

        // Kotlin AppSourceIconTrimTransformation.requestSize(sizePx):
        // (sizePx * 2f / 0.85f).roundToInt()
        XCTAssertEqual(SourceIconCropper.trimRequestSize(sizePx: 28), 66)
        XCTAssertEqual(SourceIconCropper.trimRequestSize(sizePx: 56), 132)
    }

    func testDetectSymmetricTrimMatchesKotlinThresholdsAndMargins() {
        // 200x200 image with 20px transparent border around an opaque center.
        // marginPx = round(200 * 0.025) = 5, minTrimPx = max(round(200 * 0.02), 1) = 4
        // appliedTrim = 20 - 5 = 15 >= 4 -> 15
        let w = 200
        let h = 200
        var pixels = [UInt8](repeating: 0, count: w * h * 4)
        for y in 20..<(h - 20) {
            for x in 20..<(w - 20) {
                let offset = (y * w + x) * 4
                pixels[offset] = 255
                pixels[offset + 3] = 255
            }
        }
        // Alpha <= 4 in outer border should still be treated as transparent.
        pixels[(5 * w + 5) * 4 + 3] = 4
        XCTAssertEqual(SourceIconCropper.detectSymmetricTrim(rgbaPixels: pixels, width: w, height: h), 15)

        // Alpha == 5 at (10, 10) reduces minPadding to 10 -> appliedTrim = 10 - 5 = 5 >= 4 -> 5.
        pixels[(10 * w + 10) * 4 + 3] = 5
        XCTAssertEqual(SourceIconCropper.detectSymmetricTrim(rgbaPixels: pixels, width: w, height: h), 5)

        // Alpha == 5 at (8, 8) reduces minPadding to 8 -> appliedTrim = 8 - 5 = 3 < minTrimPx(4) -> 0.
        pixels[(8 * w + 8) * 4 + 3] = 5
        XCTAssertEqual(SourceIconCropper.detectSymmetricTrim(rgbaPixels: pixels, width: w, height: h), 0)

        // Fully transparent image returns 0.
        let empty = [UInt8](repeating: 0, count: w * h * 4)
        XCTAssertEqual(SourceIconCropper.detectSymmetricTrim(rgbaPixels: empty, width: w, height: h), 0)
    }

    func testCropForSideCardAndAlphaTrimOnCGImageVerifyOrientationAndBounds() throws {
        // 100x100 RGBA image with 10px transparent padding on all sides (content in [10..89]).
        // Top half of content (y in 10..49) is red; bottom half (y in 50..89) is blue.
        // Leftmost content column (x == 10) is green so we verify CROP_LEFT = 0 preserves it.
        // Rightmost content columns (x in 80..89) are yellow so we verify CROP_RIGHT = 0.12 removes them.
        let width = 100
        let height = 100
        var rgba = [UInt8](repeating: 0, count: width * height * 4)
        for y in 10..<90 {
            for x in 10..<90 {
                let offset = (y * width + x) * 4
                if x == 10 {
                    rgba[offset] = 0; rgba[offset + 1] = 255; rgba[offset + 2] = 0; rgba[offset + 3] = 255
                } else if x >= 80 {
                    rgba[offset] = 255; rgba[offset + 1] = 255; rgba[offset + 2] = 0; rgba[offset + 3] = 255
                } else if y < 50 {
                    rgba[offset] = 255; rgba[offset + 1] = 0; rgba[offset + 2] = 0; rgba[offset + 3] = 255
                } else {
                    rgba[offset] = 0; rgba[offset + 1] = 0; rgba[offset + 2] = 255; rgba[offset + 3] = 255
                }
            }
        }

        let colorSpace = CGColorSpaceCreateDeviceRGB()
        let bitmapInfo = CGImageAlphaInfo.premultipliedLast.rawValue | CGBitmapInfo.byteOrder32Big.rawValue
        let cgImage: CGImage = try rgba.withUnsafeMutableBytes { buf in
            let ctx = try XCTUnwrap(CGContext(
                data: buf.baseAddress,
                width: width,
                height: height,
                bitsPerComponent: 8,
                bytesPerRow: width * 4,
                space: colorSpace,
                bitmapInfo: bitmapInfo
            ))
            return try XCTUnwrap(ctx.makeImage())
        }

        // Expected trim: marginPx = round(100 * 0.025) = 3, minTrimPx = 2 -> trim = 10 - 3 = 7.
        // Trimmed size: 100 - 14 = 86x86 (origin at (7, 7)).
        let trimmed = SourceIconCropper.trimTransparentPadding(cgImage)
        XCTAssertEqual(trimmed.width, 86)
        XCTAssertEqual(trimmed.height, 86)

        // Expected sideCardCrop:
        // left = 7 + round(86 * 0.0) = 7
        // top = 7 + round(86 * 0.12) = 7 + 10 = 17
        // right = 7 + 86 - round(86 * 0.12) = 93 - 10 = 83
        // bottom = 7 + 86 - round(86 * 0.12) = 93 - 10 = 83
        // outWidth = 76, outHeight = 66
        let cropped = SourceIconCropper.cropForSideCard(cgImage)
        XCTAssertEqual(cropped.width, 76)
        XCTAssertEqual(cropped.height, 66)

        // Read cropped pixels back to verify orientation and kept/removed regions.
        var outPixels = [UInt8](repeating: 0, count: cropped.width * cropped.height * 4)
        outPixels.withUnsafeMutableBytes { buf in
            if let ctx = CGContext(
                data: buf.baseAddress,
                width: cropped.width,
                height: cropped.height,
                bitsPerComponent: 8,
                bytesPerRow: cropped.width * 4,
                space: colorSpace,
                bitmapInfo: bitmapInfo
            ) {
                ctx.interpolationQuality = .none
                ctx.draw(cropped, in: CGRect(x: 0, y: 0, width: cropped.width, height: cropped.height))
            }
        }
        func pixel(x: Int, y: Int) -> (UInt8, UInt8, UInt8, UInt8) {
            let o = (y * cropped.width + x) * 4
            return (outPixels[o], outPixels[o + 1], outPixels[o + 2], outPixels[o + 3])
        }

        // Original x == 10 maps to cropped x = 10 - 7 = 3 (preserved green left edge, with 3px safety margin on left).
        XCTAssertEqual(pixel(x: 0, y: 10).3, 0, "Left safety margin (3px) should remain transparent")
        let leftEdge = pixel(x: 3, y: 10)
        XCTAssertEqual(leftEdge.0, 0)
        XCTAssertEqual(leftEdge.1, 255)
        XCTAssertEqual(leftEdge.2, 0)

        // Top row of cropped (original y == 17) is in the red top half.
        let topSample = pixel(x: 10, y: 0)
        XCTAssertEqual(topSample.0, 255)
        XCTAssertEqual(topSample.2, 0)

        // Bottom row of cropped (original y == 82) is in the blue bottom half.
        let bottomSample = pixel(x: 10, y: cropped.height - 1)
        XCTAssertEqual(bottomSample.0, 0)
        XCTAssertEqual(bottomSample.2, 255)

        // Rightmost column of cropped (original x == 82) is inside the yellow band (80..89),
        // while the outer right padding and outer yellow columns (83..89) were cropped off.
        let rightEdge = pixel(x: cropped.width - 1, y: 10)
        XCTAssertEqual(rightEdge.0, 255)
        XCTAssertEqual(rightEdge.1, 255)
        XCTAssertEqual(rightEdge.2, 0)
        XCTAssertEqual(rightEdge.3, 255)
    }

    func testImageCacheSeparatesTransformedVariantsForSamePath() throws {
        // Write a 100x100 PNG with 10px transparent padding to a temp file.
        let width = 100
        let height = 100
        var rgba = [UInt8](repeating: 0, count: width * height * 4)
        for y in 10..<90 {
            for x in 10..<90 {
                let offset = (y * width + x) * 4
                rgba[offset] = 40; rgba[offset + 1] = 120; rgba[offset + 2] = 240; rgba[offset + 3] = 255
            }
        }
        let colorSpace = CGColorSpaceCreateDeviceRGB()
        let bitmapInfo = CGImageAlphaInfo.premultipliedLast.rawValue | CGBitmapInfo.byteOrder32Big.rawValue
        let cgImage: CGImage = try rgba.withUnsafeMutableBytes { buf in
            let ctx = try XCTUnwrap(CGContext(
                data: buf.baseAddress,
                width: width,
                height: height,
                bitsPerComponent: 8,
                bytesPerRow: width * 4,
                space: colorSpace,
                bitmapInfo: bitmapInfo
            ))
            return try XCTUnwrap(ctx.makeImage())
        }
        let rep = NSBitmapImageRep(cgImage: cgImage)
        let pngData = try XCTUnwrap(rep.representation(using: .png, properties: [:]))
        let url = FileManager.default.temporaryDirectory
            .appendingPathComponent("crosspaste-icon-crop-\(UUID().uuidString).png")
        try pngData.write(to: url)
        defer { try? FileManager.default.removeItem(at: url) }

        let cache = ImageCache()
        let rawExp = expectation(description: "load raw")
        let trimExp = expectation(description: "load alphaTrim")
        let cropExp = expectation(description: "load sideCardCrop")
        var rawImg: NSImage?
        var trimImg: NSImage?
        var cropImg: NSImage?

        cache.loadImage(path: url.path, maxPixelSize: 100, transform: .none) { img in
            rawImg = img
            rawExp.fulfill()
        }
        cache.loadImage(path: url.path, maxPixelSize: 100, transform: .alphaTrim) { img in
            trimImg = img
            trimExp.fulfill()
        }
        cache.loadImage(path: url.path, maxPixelSize: 100, transform: .sideCardCrop) { img in
            cropImg = img
            cropExp.fulfill()
        }
        wait(for: [rawExp, trimExp, cropExp], timeout: 3.0)

        XCTAssertEqual(rawImg?.size, NSSize(width: 100, height: 100))
        XCTAssertEqual(trimImg?.size, NSSize(width: 86, height: 86))
        XCTAssertEqual(cropImg?.size, NSSize(width: 76, height: 66))
        XCTAssertEqual(cache.cachedImage(forPath: url.path, maxPixelSize: 100, transform: .none)?.size, NSSize(width: 100, height: 100))
        XCTAssertEqual(cache.cachedImage(forPath: url.path, maxPixelSize: 100, transform: .alphaTrim)?.size, NSSize(width: 86, height: 86))
        XCTAssertEqual(cache.cachedImage(forPath: url.path, maxPixelSize: 100, transform: .sideCardCrop)?.size, NSSize(width: 76, height: 66))
    }

    func testDefaultTypeIconColorsMatchUnifiedTonalPalette() {
        let lightText = SearchWindowMetrics.defaultTypeIconColors(for: .text, isDark: false)
        XCTAssertEqual(UInt32(bitPattern: lightText.foregroundArgb), 0xFF1D_4ED8)
        XCTAssertEqual(UInt32(bitPattern: lightText.backgroundArgb), 0xFFEA_F2FF)

        let darkImage = SearchWindowMetrics.defaultTypeIconColors(for: .image, isDark: true)
        XCTAssertEqual(UInt32(bitPattern: darkImage.foregroundArgb), 0xFFFB_7185)
        XCTAssertEqual(UInt32(bitPattern: darkImage.backgroundArgb), 0xFF5C_1E30)

        let darkColor = SearchWindowMetrics.defaultTypeIconColors(for: .color, isDark: true)
        XCTAssertEqual(UInt32(bitPattern: darkColor.foregroundArgb), 0xFFF0_ABFC)
        XCTAssertEqual(UInt32(bitPattern: darkColor.backgroundArgb), 0xFF59_1C64)

        let darkRtf = SearchWindowMetrics.defaultTypeIconColors(for: .rtf, isDark: true)
        XCTAssertEqual(UInt32(bitPattern: darkRtf.foregroundArgb), 0xFF22_D3EE)
        XCTAssertEqual(UInt32(bitPattern: darkRtf.backgroundArgb), 0xFF16_4E63)
    }

    @MainActor
    func testPasteCardRowViewRendersCroppedSourceIconFlushTopRightFullTitleHeight() throws {
        // Create a 120x120 two-tone icon (top half bright red, bottom half bright blue) with 12px
        // transparent padding. Using two distinct vertical halves proves the rendered pixels at the
        // right edge and bottom edge of the header come from the cropped icon itself rather than
        // any solid header background color.
        let width = 120
        let height = 120
        var rgba = [UInt8](repeating: 0, count: width * height * 4)
        for y in 12..<108 {
            for x in 12..<108 {
                let o = (y * width + x) * 4
                if y < 60 {
                    rgba[o] = 240; rgba[o + 1] = 20; rgba[o + 2] = 20; rgba[o + 3] = 255
                } else {
                    rgba[o] = 20; rgba[o + 1] = 20; rgba[o + 2] = 240; rgba[o + 3] = 255
                }
            }
        }
        let colorSpace = CGColorSpaceCreateDeviceRGB()
        let bitmapInfo = CGImageAlphaInfo.premultipliedLast.rawValue | CGBitmapInfo.byteOrder32Big.rawValue
        let cgImage: CGImage = try rgba.withUnsafeMutableBytes { buf in
            let ctx = try XCTUnwrap(CGContext(
                data: buf.baseAddress,
                width: width,
                height: height,
                bitsPerComponent: 8,
                bytesPerRow: width * 4,
                space: colorSpace,
                bitmapInfo: bitmapInfo
            ))
            return try XCTUnwrap(ctx.makeImage())
        }
        let iconRep = NSBitmapImageRep(cgImage: cgImage)
        let pngData = try XCTUnwrap(iconRep.representation(using: .png, properties: [:]))
        let iconURL = FileManager.default.temporaryDirectory
            .appendingPathComponent("crosspaste-card-flush-icon-\(UUID().uuidString).png")
        try pngData.write(to: iconURL)
        defer { try? FileManager.default.removeItem(at: iconURL) }

        let metrics = SearchWindowMetrics(searchWindowHeight: SearchWindowMetrics.defaultHeight)
        // Pre-warm ImageCache for both 1x and 2x display scales so rendering is synchronous.
        for scale in [1.0, 2.0] {
            let sizePx = max(Int((metrics.cardTitleHeight * scale).rounded()), 1)
            let req = SourceIconCropper.sideCardRequestSize(sizePx: sizePx)
            let exp = expectation(description: "warm icon cache \(scale)x")
            ImageCache.shared.loadImage(path: iconURL.path, maxPixelSize: req, transform: .sideCardCrop) { _ in
                exp.fulfill()
            }
            wait(for: [exp], timeout: 2.0)
        }

        let card = PasteCardViewModel(
            id: 202,
            createdAtMs: 1_700_000_000_000,
            kind: .text,
            preview: "Body text",
            title: "Very Long Clipboard Title That Should Truncate Before The Icon",
            sourceApp: "GreenApp",
            sourceIconPath: iconURL.path,
            thumbnailPath: nil,
            colorArgb: nil,
            fileCount: nil,
            charCount: 9,
            urlTitle: nil,
            urlRaw: nil,
            primaryFileName: nil,
            primaryFilePath: nil,
            externalFolderName: nil,
            isRefFiles: false,
            imageWidth: nil,
            imageHeight: nil,
            richBackgroundArgb: nil,
            richPreviewHtml: nil,
            richPreviewRtf: nil,
            sizeBytes: 9,
            favorite: false,
            isRemote: false,
            isLoading: false
        )

        let view = PasteCardRowView(
            card: card,
            index: 0,
            metrics: metrics,
            isSelected: false,
            showTop9: false,
            relativeTime: "now",
            tags: [],
            connectedDevices: [],
            onSelect: {},
            onDoubleTap: {},
            onCopy: {},
            onPaste: { _ in },
            onOpenDetail: {},
            onToggleTag: { _ in },
            onDelete: {}
        )

        let size = NSSize(width: metrics.cardSize, height: metrics.cardSize)
        let window = NSWindow(
            contentRect: NSRect(origin: NSPoint(x: -2000, y: -2000), size: size),
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        window.isOpaque = false
        window.backgroundColor = .clear

        let hosting = NSHostingView(rootView: view)
        hosting.frame = NSRect(origin: .zero, size: size)
        window.contentView = hosting
        window.layoutIfNeeded()
        hosting.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.1))

        guard let rep = hosting.bitmapImageRepForCachingDisplay(in: hosting.bounds) else {
            XCTFail("Failed to allocate bitmap image rep")
            return
        }
        hosting.cacheDisplay(in: hosting.bounds, to: rep)

        let scaleX = Double(rep.pixelsWide) / Double(metrics.cardSize)
        let scaleY = Double(rep.pixelsHigh) / Double(metrics.cardSize)

        // Sample right next to the trailing edge in the upper half (2pt from right, 30% down titleHeader)
        // and near the bottom of titleHeader (10pt from right, 3pt above titleHeader bottom).
        // The upper sample must be red-dominant and the bottom sample blue-dominant, proving zero
        // trailing padding, full cardTitleHeight vertical fill, and correct top-to-bottom orientation.
        let rightEdgeX = Int((Double(metrics.cardSize) - 2.0) * scaleX)
        let rightEdgeY = Int((Double(metrics.cardTitleHeight) * 0.3) * scaleY)
        let rightEdgeColor = try XCTUnwrap(rep.colorAt(x: rightEdgeX, y: rightEdgeY)?.usingColorSpace(.deviceRGB))
        XCTAssertGreaterThan(
            rightEdgeColor.redComponent - rightEdgeColor.blueComponent,
            0.4,
            "Upper right edge should render top red half of cropped icon flush against right edge"
        )

        let bottomHeaderX = Int((Double(metrics.cardSize) - 10.0) * scaleX)
        let bottomHeaderY = Int((Double(metrics.cardTitleHeight) - 3.0) * scaleY)
        let bottomOfHeaderColor = try XCTUnwrap(rep.colorAt(x: bottomHeaderX, y: bottomHeaderY)?.usingColorSpace(.deviceRGB))
        XCTAssertGreaterThan(
            bottomOfHeaderColor.blueComponent - bottomOfHeaderColor.redComponent,
            0.4,
            "Bottom of title header should render bottom blue half of cropped icon spanning full cardTitleHeight"
        )

        // Meanwhile, the top-right outer corner pixel must still be clipped transparent by the 10pt card corner radius.
        let topRightCornerAlpha = rep.colorAt(x: rep.pixelsWide - 1, y: 0)?.alphaComponent ?? 1.0
        XCTAssertLessThan(topRightCornerAlpha, 0.25)
    }

    func testSideCardDisplaySizeCapsWideIconsAndPreservesSquareFullHeight() {
        let metrics = SearchWindowMetrics(searchWindowHeight: SearchWindowMetrics.defaultHeight)
        let maxWidth = metrics.cardSize * SearchWindowMetrics.maxSideIconWidthRatio

        // Normal square icon after sideCardCrop (76x66): fills full cardTitleHeight without hitting cap.
        let square = SourceIconCropper.sideCardDisplaySize(
            imageSize: CGSize(width: 76, height: 66),
            titleHeight: metrics.cardTitleHeight,
            maxWidth: maxWidth
        )
        XCTAssertEqual(square.height, metrics.cardTitleHeight, accuracy: 0.01)
        XCTAssertEqual(square.width, metrics.cardTitleHeight * (76.0 / 66.0), accuracy: 0.01)
        XCTAssertLessThan(square.width, maxWidth)

        // Wide 400x80 icon after crop (352x61): capped at maxWidth and scaled down proportionally.
        let wide = SourceIconCropper.sideCardDisplaySize(
            imageSize: CGSize(width: 352, height: 61),
            titleHeight: metrics.cardTitleHeight,
            maxWidth: maxWidth
        )
        XCTAssertEqual(wide.width, maxWidth, accuracy: 0.01)
        XCTAssertEqual(wide.height, maxWidth * (61.0 / 352.0), accuracy: 0.01)
        XCTAssertLessThan(wide.height, metrics.cardTitleHeight)
    }

    @MainActor
    func testPasteCardRowViewWithWideSourceIconPreservesTitleAndTimeArea() throws {
        // Create a panoramic 400x80 bright red PNG (simulating a wide Linux desktop entry icon).
        let width = 400
        let height = 80
        var rgba = [UInt8](repeating: 0, count: width * height * 4)
        for y in 0..<height {
            for x in 0..<width {
                let o = (y * width + x) * 4
                rgba[o] = 240; rgba[o + 1] = 20; rgba[o + 2] = 20; rgba[o + 3] = 255
            }
        }
        let colorSpace = CGColorSpaceCreateDeviceRGB()
        let bitmapInfo = CGImageAlphaInfo.premultipliedLast.rawValue | CGBitmapInfo.byteOrder32Big.rawValue
        let cgImage: CGImage = try rgba.withUnsafeMutableBytes { buf in
            let ctx = try XCTUnwrap(CGContext(
                data: buf.baseAddress,
                width: width,
                height: height,
                bitsPerComponent: 8,
                bytesPerRow: width * 4,
                space: colorSpace,
                bitmapInfo: bitmapInfo
            ))
            return try XCTUnwrap(ctx.makeImage())
        }
        let iconRep = NSBitmapImageRep(cgImage: cgImage)
        let pngData = try XCTUnwrap(iconRep.representation(using: .png, properties: [:]))
        let iconURL = FileManager.default.temporaryDirectory
            .appendingPathComponent("crosspaste-wide-icon-\(UUID().uuidString).png")
        try pngData.write(to: iconURL)
        defer { try? FileManager.default.removeItem(at: iconURL) }

        let metrics = SearchWindowMetrics(searchWindowHeight: SearchWindowMetrics.defaultHeight)
        for scale in [1.0, 2.0] {
            let sizePx = max(Int((metrics.cardTitleHeight * scale).rounded()), 1)
            let req = SourceIconCropper.sideCardRequestSize(sizePx: sizePx)
            let exp = expectation(description: "warm wide icon cache \(scale)x")
            ImageCache.shared.loadImage(path: iconURL.path, maxPixelSize: req, transform: .sideCardCrop) { _ in
                exp.fulfill()
            }
            wait(for: [exp], timeout: 2.0)
        }

        let card = PasteCardViewModel(
            id: 203,
            createdAtMs: 1_700_000_000_000,
            kind: .text,
            preview: "Body text",
            title: "Clipboard Title",
            sourceApp: "WideLinuxApp",
            sourceIconPath: iconURL.path,
            thumbnailPath: nil,
            colorArgb: nil,
            fileCount: nil,
            charCount: 9,
            urlTitle: nil,
            urlRaw: nil,
            primaryFileName: nil,
            primaryFilePath: nil,
            externalFolderName: nil,
            isRefFiles: false,
            imageWidth: nil,
            imageHeight: nil,
            richBackgroundArgb: nil,
            richPreviewHtml: nil,
            richPreviewRtf: nil,
            sizeBytes: 9,
            favorite: false,
            isRemote: false,
            isLoading: false
        )

        let view = PasteCardRowView(
            card: card,
            index: 0,
            metrics: metrics,
            isSelected: false,
            showTop9: false,
            relativeTime: "2m ago",
            tags: [],
            connectedDevices: [],
            onSelect: {},
            onDoubleTap: {},
            onCopy: {},
            onPaste: { _ in },
            onOpenDetail: {},
            onToggleTag: { _ in },
            onDelete: {}
        )

        let size = NSSize(width: metrics.cardSize, height: metrics.cardSize)
        let window = NSWindow(
            contentRect: NSRect(origin: NSPoint(x: -2000, y: -2000), size: size),
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        window.isOpaque = false
        window.backgroundColor = .clear

        let hosting = NSHostingView(rootView: view)
        hosting.frame = NSRect(origin: .zero, size: size)
        window.contentView = hosting
        window.layoutIfNeeded()
        hosting.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.1))

        guard let rep = hosting.bitmapImageRepForCachingDisplay(in: hosting.bounds) else {
            XCTFail("Failed to allocate bitmap image rep")
            return
        }
        hosting.cacheDisplay(in: hosting.bounds, to: rep)

        let scaleX = Double(rep.pixelsWide) / Double(metrics.cardSize)
        let scaleY = Double(rep.pixelsHigh) / Double(metrics.cardSize)

        // The wide icon must still render flush at the right edge (vertical center of header).
        let rightCenterX = Int((Double(metrics.cardSize) - 2.0) * scaleX)
        let rightCenterY = Int((Double(metrics.cardTitleHeight) * 0.5) * scaleY)
        let rightCenterColor = try XCTUnwrap(rep.colorAt(x: rightCenterX, y: rightCenterY)?.usingColorSpace(.deviceRGB))
        XCTAssertGreaterThan(rightCenterColor.redComponent - rightCenterColor.blueComponent, 0.4)

        // The left half of the title header (x in [16..100]pt) must NOT be covered by the wide red
        // icon — it should contain rendered title/time text contrasting with the header background.
        let bgX = Int(4.0 * scaleX)
        let bgY = Int((Double(metrics.cardTitleHeight) * 0.5) * scaleY)
        let bgColor = try XCTUnwrap(rep.colorAt(x: bgX, y: bgY)?.usingColorSpace(.deviceRGB))

        var titleTextPixels = 0
        let scanMinX = Int(16.0 * scaleX)
        let scanMaxX = Int(100.0 * scaleX)
        let scanMinY = Int(8.0 * scaleY)
        let scanMaxY = Int((Double(metrics.cardTitleHeight) - 8.0) * scaleY)
        for y in scanMinY..<scanMaxY {
            for x in scanMinX..<scanMaxX {
                if let c = rep.colorAt(x: x, y: y)?.usingColorSpace(.deviceRGB) {
                    let diff = abs(c.redComponent - bgColor.redComponent)
                        + abs(c.greenComponent - bgColor.greenComponent)
                        + abs(c.blueComponent - bgColor.blueComponent)
                    if diff > 0.35 {
                        titleTextPixels += 1
                    }
                }
            }
        }
        XCTAssertGreaterThan(
            titleTextPixels,
            20,
            "Title and relative time must remain visibly rendered when source icon is wide (400x80)"
        )
    }

    func testImageCacheCoalescesConcurrentSourceIconCropsAndIsolatesFromThumbnailEviction() throws {
        // Write a 100x100 PNG with 10px transparent padding to a temp file.
        let width = 100
        let height = 100
        var rgba = [UInt8](repeating: 0, count: width * height * 4)
        for y in 10..<90 {
            for x in 10..<90 {
                let o = (y * width + x) * 4
                rgba[o] = 30; rgba[o + 1] = 160; rgba[o + 2] = 240; rgba[o + 3] = 255
            }
        }
        let colorSpace = CGColorSpaceCreateDeviceRGB()
        let bitmapInfo = CGImageAlphaInfo.premultipliedLast.rawValue | CGBitmapInfo.byteOrder32Big.rawValue
        let cgImage: CGImage = try rgba.withUnsafeMutableBytes { buf in
            let ctx = try XCTUnwrap(CGContext(
                data: buf.baseAddress,
                width: width,
                height: height,
                bitsPerComponent: 8,
                bytesPerRow: width * 4,
                space: colorSpace,
                bitmapInfo: bitmapInfo
            ))
            return try XCTUnwrap(ctx.makeImage())
        }
        let pngData = try XCTUnwrap(NSBitmapImageRep(cgImage: cgImage).representation(using: .png, properties: [:]))
        let iconURL = FileManager.default.temporaryDirectory
            .appendingPathComponent("crosspaste-singleflight-icon-\(UUID().uuidString).png")
        try pngData.write(to: iconURL)
        defer { try? FileManager.default.removeItem(at: iconURL) }

        // Small thumbnail limit (2) verifies thumbnail pressure cannot evict cropped source icons.
        let cache = ImageCache(thumbnailCountLimit: 2, maxSourceIconEntries: 32)
        let requestCount = 20
        var expectations: [XCTestExpectation] = []
        var results = Array<NSImage?>(repeating: nil, count: requestCount)

        for i in 0..<requestCount {
            let exp = expectation(description: "concurrent crop \(i)")
            expectations.append(exp)
            cache.loadImage(path: iconURL.path, maxPixelSize: 100, transform: .sideCardCrop) { img in
                results[i] = img
                exp.fulfill()
            }
        }
        wait(for: expectations, timeout: 3.0)

        XCTAssertEqual(cache.decodeCount, 1, "Concurrent requests for identical icon must only decode/crop once")
        let first = try XCTUnwrap(results[0])
        XCTAssertEqual(first.size, NSSize(width: 76, height: 66))
        for img in results {
            XCTAssertTrue(img === first, "All callers must reuse the exact same cropped NSImage instance")
        }

        // Fill thumbnail cache well past thumbnailCountLimit (2) with `.none` decodes.
        var thumbExps: [XCTestExpectation] = []
        for size in [40, 50, 60, 70, 80] {
            let exp = expectation(description: "thumb \(size)")
            thumbExps.append(exp)
            cache.loadImage(path: iconURL.path, maxPixelSize: size, transform: .none) { _ in
                exp.fulfill()
            }
        }
        wait(for: thumbExps, timeout: 3.0)

        // Cropped source icon must remain cached and never re-crop.
        let decodeCountBefore = cache.decodeCount
        let cachedAgain = cache.cachedImage(forPath: iconURL.path, maxPixelSize: 100, transform: .sideCardCrop)
        XCTAssertTrue(cachedAgain === first)
        XCTAssertEqual(cache.decodeCount, decodeCountBefore)
    }
}
