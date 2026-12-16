import AppKit
import CrossPasteCore
import CrossPasteFFI
import ImageIO
import SwiftUI
import UniformTypeIdentifiers
import XCTest

final class ImageClipboardParityTests: XCTestCase {
    // MARK: - SmartImageDisplayStrategy (1:1 with Kotlin SmartImageDisplayStrategy.kt)

    func testSmartImageDisplayStrategyMatchesKotlinThresholdsAndModes() {
        let strategy = SmartImageDisplayStrategy.default
        let dst = CGSize(width: 252, height: 192)

        // 1) Long screenshot: aspectRatio > 3.0 AND height > 2000 -> FillWidth + TopCenter.
        let longShot = strategy.compute(srcSize: CGSize(width: 1080, height: 4000), dstSize: dst)
        XCTAssertEqual(longShot.contentScale, .fillWidth)
        XCTAssertEqual(longShot.alignment, .top)

        // Boundary: ratio > 3.0 but height == 2000 (not > 2000) -> Fit + Center.
        let shortTall = strategy.compute(srcSize: CGSize(width: 500, height: 2000), dstSize: dst)
        XCTAssertEqual(shortTall.contentScale, .fit)
        XCTAssertEqual(shortTall.alignment, .center)

        // Boundary: height > 2000 but ratio == 3.0 (not > 3.0) -> Fit + Center.
        let exact3x = strategy.compute(srcSize: CGSize(width: 1000, height: 3000), dstSize: dst)
        XCTAssertEqual(exact3x.contentScale, .fit)
        XCTAssertEqual(exact3x.alignment, .center)

        // 2) Similar aspect ratios (ratioDifference < 0.3) -> Crop + Center.
        for src in [
            CGSize(width: 1920, height: 1080), // 16:9
            CGSize(width: 2880, height: 1800), // 16:10 Retina screenshot
            CGSize(width: 1600, height: 1200), // 4:3
            CGSize(width: 512, height: 512),   // 1:1 square
        ] {
            let result = strategy.compute(srcSize: src, dstSize: dst)
            XCTAssertEqual(result.contentScale, .crop, "Expected .crop for \(src)")
            XCTAssertEqual(result.alignment, .center)
        }

        // 3) Very different aspect ratios (ratioDifference >= 0.3) -> Fit + Center.
        for src in [
            CGSize(width: 1920, height: 400),  // ultra-wide banner
            CGSize(width: 1170, height: 2532), // regular portrait phone screenshot
            CGSize(width: 100, height: 400),   // small tall strip
        ] {
            let result = strategy.compute(srcSize: src, dstSize: dst)
            XCTAssertEqual(result.contentScale, .fit, "Expected .fit for \(src)")
            XCTAssertEqual(result.alignment, .center)
        }
    }

    func testSmartImageDisplayStrategyRequestAndDecodePixelSizes() {
        let strategy = SmartImageDisplayStrategy.default
        let targetPx = CGSize(width: 504, height: 384) // 252x192 @ 2x Retina

        // 16:9 crop decode preserves full vertical 384px -> width ~683px.
        let req16x9 = strategy.computeRequestSize(srcSize: CGSize(width: 1920, height: 1080), dstSize: targetPx)
        XCTAssertEqual(req16x9.width, 682.667, accuracy: 0.5)
        XCTAssertEqual(req16x9.height, 384.0, accuracy: 0.5)
        XCTAssertEqual(
            strategy.computeDecodeMaxPixelSize(srcSize: CGSize(width: 1920, height: 1080), targetSizePx: targetPx),
            683
        )

        // Long screenshot (1080x4000) needs 504px width -> 1867px max edge so FillWidth stays sharp on Retina.
        let reqLong = strategy.computeRequestSize(srcSize: CGSize(width: 1080, height: 4000), dstSize: targetPx)
        XCTAssertEqual(reqLong.width, 504.0, accuracy: 0.5)
        XCTAssertEqual(reqLong.height, 1866.667, accuracy: 0.5)
        XCTAssertEqual(
            strategy.computeDecodeMaxPixelSize(srcSize: CGSize(width: 1080, height: 4000), targetSizePx: targetPx),
            1867
        )

        // Extreme long screenshot defaults to Core's unified 2048 px cap while still honoring explicit caps.
        XCTAssertEqual(SmartImageDisplayStrategy.cardDecodeMaxCap, 2048)
        XCTAssertEqual(SmartImageDisplayStrategy.minTopSliceTargetPx, 64)
        XCTAssertEqual(
            strategy.computeDecodeMaxPixelSize(srcSize: CGSize(width: 1080, height: 20000), targetSizePx: targetPx),
            2048
        )
        XCTAssertEqual(
            strategy.computeDecodeMaxPixelSize(
                srcSize: CGSize(width: 1080, height: 20000),
                targetSizePx: targetPx,
                maxCap: 4096
            ),
            4096
        )

        // Small image never asks ImageIO to upscale beyond native dimensions.
        XCTAssertEqual(
            strategy.computeDecodeMaxPixelSize(srcSize: CGSize(width: 64, height: 64), targetSizePx: targetPx),
            64
        )
    }

    func testLongScreenshotTopSlicePlanAndStaticDecodeRequestBoundPeakDecodeHeight() {
        let strategy = SmartImageDisplayStrategy.default

        // Typical long screenshot (1080x4000) in 252x192 @ 2x (504x384 px) card:
        // fits within macOS 2048 px ImageIO cap -> full 504px Retina width and 504x504 top slice.
        let typicalPlan = strategy.computeLongScreenshotTopSlicePlan(
            rawWidth: 1080,
            rawHeight: 4000,
            orientedWidth: 1080,
            orientedHeight: 4000,
            targetWidthPx: 504,
            targetHeightPx: 384
        )
        XCTAssertEqual(typicalPlan?.scaledWidth, 504)
        XCTAssertEqual(typicalPlan?.scaledHeight, 1867)
        XCTAssertEqual(typicalPlan?.needsScaling, true)
        XCTAssertEqual(typicalPlan?.sliceWidth, 504)
        XCTAssertEqual(typicalPlan?.sliceHeight, 504)

        let typicalReq = strategy.resolveStaticDecodeRequest(
            sourcePixelSize: CGSize(width: 1080, height: 4000),
            containerSize: CGSize(width: 252, height: 192),
            displayScale: 2.0
        )
        XCTAssertEqual(typicalReq.maxPixelSize, 1867)
        XCTAssertEqual(typicalReq.maxCropHeightPx, 504)

        // Extreme 1000x15000 long screenshot is clamped to cardDecodeMaxCap (2048 px) before ImageIO
        // so transient decode footprint stays bounded instead of allocating a 504x7560 intermediate.
        let extremePlan = strategy.computeLongScreenshotTopSlicePlan(
            rawWidth: 1000,
            rawHeight: 15_000,
            orientedWidth: 1000,
            orientedHeight: 15_000,
            targetWidthPx: 504,
            targetHeightPx: 384
        )
        XCTAssertNotNil(extremePlan)
        XCTAssertLessThanOrEqual(extremePlan?.scaledHeight ?? .max, UInt32(SmartImageDisplayStrategy.cardDecodeMaxCap))
        XCTAssertEqual(extremePlan?.scaledWidth, 136)
        XCTAssertEqual(extremePlan?.sliceWidth, 136)
        XCTAssertEqual(extremePlan?.sliceHeight, 504)

        let extremeReq = strategy.resolveStaticDecodeRequest(
            sourcePixelSize: CGSize(width: 1000, height: 15_000),
            containerSize: CGSize(width: 252, height: 192),
            displayScale: 2.0
        )
        XCTAssertLessThanOrEqual(extremeReq.maxPixelSize, SmartImageDisplayStrategy.cardDecodeMaxCap)
        XCTAssertEqual(extremeReq.maxCropHeightPx, 504)

        // Narrow long screenshot (400x4800) with explicit high maxScaledHeight (e.g. WIC 65535)
        // never upscales past 400px native width.
        let narrowPlan = strategy.computeLongScreenshotTopSlicePlan(
            rawWidth: 400,
            rawHeight: 4800,
            orientedWidth: 400,
            orientedHeight: 4800,
            targetWidthPx: 504,
            targetHeightPx: 384,
            maxScaledHeight: 65_535
        )
        XCTAssertEqual(narrowPlan?.scaledWidth, 400)
        XCTAssertEqual(narrowPlan?.scaledHeight, 4800)
        XCTAssertEqual(narrowPlan?.needsScaling, false)
        XCTAssertEqual(narrowPlan?.sliceWidth, 400)
        XCTAssertEqual(narrowPlan?.sliceHeight, 504)

        // Ordinary portrait / detail fit strategy must NOT top-crop.
        let ordinaryReq = strategy.resolveStaticDecodeRequest(
            sourcePixelSize: CGSize(width: 1000, height: 1050),
            containerSize: CGSize(width: 252, height: 192),
            displayScale: 2.0
        )
        XCTAssertNil(ordinaryReq.maxCropHeightPx)

        let detailFitStrategy = SmartImageDisplayStrategy(
            longScreenshotThreshold: .greatestFiniteMagnitude,
            longScreenshotMinHeight: .greatestFiniteMagnitude,
            aspectRatioDifferenceThreshold: 0
        )
        let detailReq = detailFitStrategy.resolveStaticDecodeRequest(
            sourcePixelSize: CGSize(width: 1000, height: 15_000),
            containerSize: CGSize(width: 488, height: 240),
            displayScale: 2.0
        )
        XCTAssertNil(detailReq.maxCropHeightPx)
    }

    // MARK: - Formatting & Labels (1:1 with FileUtils.formatBytes & ImageSidePreviewView.kt)

    func testFormatByteCountMatchesKotlinFileUtilsVectors() {
        XCTAssertEqual(ColorFormatting.formatByteCount(0), "")
        XCTAssertEqual(ColorFormatting.formatByteCount(-10), "")
        XCTAssertEqual(ColorFormatting.formatByteCount(500), "500 B")
        XCTAssertEqual(ColorFormatting.formatByteCount(1023), "1023 B")
        XCTAssertEqual(ColorFormatting.formatByteCount(1024), "1 KB")
        XCTAssertEqual(ColorFormatting.formatByteCount(1536), "1.5 KB")
        XCTAssertEqual(ColorFormatting.formatByteCount(1024 * 1024), "1 MB")
        XCTAssertEqual(ColorFormatting.formatByteCount(1_863_330), "1.7 MB")
        XCTAssertEqual(ColorFormatting.formatByteCount(1024 * 1024 * 1024), "1 GB")
    }

    func testImageInfoLabelFormattersAndBadgeCapMatchKotlin() {
        XCTAssertEqual(ImageInfoLabelsView.formatLabel(from: "png"), "PNG")
        XCTAssertEqual(ImageInfoLabelsView.formatLabel(from: "  jpeg "), "JPEG")
        XCTAssertNil(ImageInfoLabelsView.formatLabel(from: "   "))
        XCTAssertNil(ImageInfoLabelsView.formatLabel(from: nil))

        XCTAssertEqual(ImageInfoLabelsView.resolutionLabel(width: 1920, height: 1080), "1920 × 1080")
        XCTAssertNil(ImageInfoLabelsView.resolutionLabel(width: 0, height: 1080))
        XCTAssertNil(ImageInfoLabelsView.resolutionLabel(width: nil, height: 1080))

        XCTAssertEqual(ImageInfoLabelsView.fileSizeLabel(bytes: 1536), "1.5 KB")
        XCTAssertNil(ImageInfoLabelsView.fileSizeLabel(bytes: 0))

        XCTAssertEqual(ImageCountBadgeView.formattedLabel(for: 2), "2")
        XCTAssertEqual(ImageCountBadgeView.formattedLabel(for: 99), "99")
        XCTAssertEqual(ImageCountBadgeView.formattedLabel(for: 100), "99+")
        XCTAssertEqual(ImageCountBadgeView.formattedLabel(for: 250), "99+")
    }

    // MARK: - ImageMetadataCache & AnimatedImageFrameDecoder

    func testImageMetadataCacheSwapsExifRotatedDimensionsAndReadsFileSize() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("cp-img-meta-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }

        let jpegURL = dir.appendingPathComponent("rotated.jpg")
        try writeSolidJPEG(width: 400, height: 200, orientation: 6, to: jpegURL)

        let meta = try XCTUnwrap(ImageMetadataCache.readSync(atPath: jpegURL.path))
        // Orientation 6 rotates 90 deg CW: displayed size is 200 x 400.
        XCTAssertEqual(meta.pixelWidth, 200)
        XCTAssertEqual(meta.pixelHeight, 400)
        XCTAssertGreaterThan(meta.fileSizeBytes, 0)
        XCTAssertEqual(meta.frameCount, 1)
        XCTAssertFalse(meta.isAnimated)
    }

    func testAnimatedImageFrameDecoderReadsMultiFrameGifAndClampsMinDuration() throws {
        XCTAssertEqual(AnimatedImageFrameDecoder.clampedFrameDurationMs(nil), 20)
        XCTAssertEqual(AnimatedImageFrameDecoder.clampedFrameDurationMs(0), 20)
        XCTAssertEqual(AnimatedImageFrameDecoder.clampedFrameDurationMs(10), 20)
        XCTAssertEqual(AnimatedImageFrameDecoder.clampedFrameDurationMs(20), 20)
        XCTAssertEqual(AnimatedImageFrameDecoder.clampedFrameDurationMs(120), 120)

        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("cp-gif-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }

        let gifURL = dir.appendingPathComponent("anim.gif")
        try writeTwoFrameGIF(
            width: 32,
            height: 24,
            firstDelaySeconds: 0.0,   // explicit 0s must clamp to 20ms (not 100ms browser fallback)
            secondDelaySeconds: 0.15, // 150ms
            to: gifURL
        )

        let meta = try XCTUnwrap(ImageMetadataCache.readSync(atPath: gifURL.path))
        XCTAssertEqual(meta.pixelWidth, 32)
        XCTAssertEqual(meta.pixelHeight, 24)
        XCTAssertEqual(meta.frameCount, 2)
        XCTAssertTrue(meta.isAnimated)

        let decoder = try XCTUnwrap(AnimatedImageFrameDecoder(path: gifURL.path, maxPixelSize: 64))
        XCTAssertEqual(decoder.frameCount, 2)
        XCTAssertEqual(decoder.sourcePixelSize, CGSize(width: 32, height: 24))
        XCTAssertEqual(decoder.frameDelayMs(at: 0), 20)
        XCTAssertEqual(decoder.frameDelayMs(at: 1), 150)

        let frame0 = try XCTUnwrap(decoder.decodeFrame(at: 0))
        let frame1 = try XCTUnwrap(decoder.decodeFrame(at: 1))
        XCTAssertEqual(Int(frame0.size.width), 32)
        XCTAssertEqual(Int(frame1.size.height), 24)

        // Frame 0 is red, frame 1 is blue.
        let p0 = try pixelRGBA(in: frame0, x: 16, y: 12)
        let p1 = try pixelRGBA(in: frame1, x: 16, y: 12)
        XCTAssertGreaterThan(p0.r, 200)
        XCTAssertLessThan(p0.b, 40)
        XCTAssertGreaterThan(p1.b, 200)
        XCTAssertLessThan(p1.r, 40)
    }

    func testSVGDimensionParserAndMetadataReadSyncFromRealSVGFile() throws {
        let explicit = #"<svg xmlns="http://www.w3.org/2000/svg" width="320px" height="180px"></svg>"#
        let parsedExplicit = ImageMetadataCache.parseSVGDimensions(fromHeader: explicit)
        XCTAssertEqual(parsedExplicit?.width, 320)
        XCTAssertEqual(parsedExplicit?.height, 180)

        let viewBox = #"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 640 480"></svg>"#
        let parsedViewBox = ImageMetadataCache.parseSVGDimensions(fromHeader: viewBox)
        XCTAssertEqual(parsedViewBox?.width, 640)
        XCTAssertEqual(parsedViewBox?.height, 480)

        // Real SVG file on disk: macOS ImageIO returns a non-nil CGImageSource with 0 frames;
        // ImageMetadataCache.readSync must still fall back to parseSVGDimensions.
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("cp-svg-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }

        let svgURL = dir.appendingPathComponent("diagram.svg")
        try viewBox.write(to: svgURL, atomically: true, encoding: .utf8)

        let meta = try XCTUnwrap(ImageMetadataCache.readSync(atPath: svgURL.path))
        XCTAssertEqual(meta.pixelWidth, 640)
        XCTAssertEqual(meta.pixelHeight, 480)
        XCTAssertGreaterThan(meta.fileSizeBytes, 0)
        XCTAssertFalse(meta.isAnimated)

        // Out-of-range (> Int.max), infinite (> 1e308), and sub-pixel (< 0.5) SVG dimensions must
        // never crash and should safely omit dimensions.
        let hugeDigits = String(repeating: "9", count: 30)
        let infiniteDigits = String(repeating: "9", count: 320)
        XCTAssertNil(ImageMetadataCache.parseSVGDimensions(fromHeader: #"<svg width="\#(hugeDigits)" height="100"></svg>"#))
        XCTAssertNil(ImageMetadataCache.parseSVGDimensions(fromHeader: #"<svg viewBox="0 0 \#(infiniteDigits) 100"></svg>"#))
        XCTAssertNil(ImageMetadataCache.parseSVGDimensions(fromHeader: #"<svg width="0.2" height="0.2"></svg>"#))

        let hugeSvgURL = dir.appendingPathComponent("huge.svg")
        try #"<svg xmlns="http://www.w3.org/2000/svg" width="\#(hugeDigits)" height="\#(hugeDigits)"></svg>"#
            .write(to: hugeSvgURL, atomically: true, encoding: .utf8)
        let hugeMeta = try XCTUnwrap(ImageMetadataCache.readSync(atPath: hugeSvgURL.path))
        XCTAssertNil(hugeMeta.pixelWidth)
        XCTAssertNil(hugeMeta.pixelHeight)
        XCTAssertGreaterThan(hugeMeta.fileSizeBytes, 0)
    }

    func testHeicsSequenceDetectedAsAnimatedInMetadataCache() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("cp-heics-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }

        let heicsURL = dir.appendingPathComponent("sequence.heics")
        let frame0 = try makeSolidCGImage(width: 24, height: 24, r: 255, g: 0, b: 0, a: 255)
        let frame1 = try makeSolidCGImage(width: 24, height: 24, r: 0, g: 255, b: 0, a: 255)
        if let dest = CGImageDestinationCreateWithURL(heicsURL as CFURL, "public.heics" as CFString, 2, nil) {
            let props: [CFString: Any] = [
                kCGImagePropertyHEICSDictionary: [kCGImagePropertyHEICSUnclampedDelayTime: 0.08],
            ]
            CGImageDestinationAddImage(dest, frame0, props as CFDictionary)
            CGImageDestinationAddImage(dest, frame1, props as CFDictionary)
            XCTAssertTrue(CGImageDestinationFinalize(dest))

            let meta = try XCTUnwrap(ImageMetadataCache.readSync(atPath: heicsURL.path))
            XCTAssertEqual(meta.frameCount, 2)
            XCTAssertTrue(meta.isAnimated)
        }
    }

    // MARK: - Visual Pixel Parity (Checkerboard, Long Screenshot Top-Crop, Transparent PNG)

    @MainActor
    func testTransparentBackgroundViewRendersExactFivePointCheckerboard() throws {
        let renderer = ImageRenderer(
            content: TransparentBackgroundView()
                .frame(width: 20, height: 20)
        )
        renderer.proposedSize = ProposedViewSize(width: 20, height: 20)
        renderer.scale = 1.0
        let cgImage = try XCTUnwrap(renderer.cgImage)
        let image = NSImage(cgImage: cgImage, size: NSSize(width: 20, height: 20))

        // Tile (0,0) -> (0+0)%2 == 0 -> #E2E2E2 (226)
        let topLeft = try pixelRGBA(in: image, x: 2, y: 2)
        XCTAssertEqual(Int(topLeft.r), 226, accuracy: 3)
        XCTAssertEqual(Int(topLeft.g), 226, accuracy: 3)
        XCTAssertEqual(Int(topLeft.b), 226, accuracy: 3)

        // Tile (1,0) at x=7, y=2 -> (1+0)%2 == 1 -> #FFFFFF (255)
        let topRight = try pixelRGBA(in: image, x: 7, y: 2)
        XCTAssertEqual(Int(topRight.r), 255, accuracy: 2)
        XCTAssertEqual(Int(topRight.g), 255, accuracy: 2)
        XCTAssertEqual(Int(topRight.b), 255, accuracy: 2)

        // Tile (0,1) at x=2, y=7 -> #FFFFFF (255)
        let bottomLeft = try pixelRGBA(in: image, x: 2, y: 7)
        XCTAssertEqual(Int(bottomLeft.r), 255, accuracy: 2)

        // Tile (1,1) at x=7, y=7 -> #E2E2E2 (226)
        let bottomRight = try pixelRGBA(in: image, x: 7, y: 7)
        XCTAssertEqual(Int(bottomRight.r), 226, accuracy: 3)
    }

    @MainActor
    func testLongScreenshotCardAlignsToTopAndTransparentPngShowsCheckerboard() throws {
        let metrics = SearchWindowMetrics(searchWindowHeight: SearchWindowMetrics.defaultHeight)

        // 1) Long screenshot (100x400 thumbnail representing 1080x4000 source): top half red, bottom half blue.
        let longThumb = makeSplitVerticalImage(
            width: 100,
            height: 400,
            topColor: NSColor(srgbRed: 1, green: 0, blue: 0, alpha: 1),
            bottomColor: NSColor(srgbRed: 0, green: 0, blue: 1, alpha: 1)
        )
        let longCard = makeImageCard(id: 1, width: 1080, height: 4000, sizeBytes: 512_000)
        let longRow = makeRowView(card: longCard, metrics: metrics)
        let longSnapshot = try XCTUnwrap(
            longRow.renderDragSnapshotImage(
                colorScheme: .light,
                displayScale: 1.0,
                loadedThumbnail: longThumb,
                isAnimatedImage: false
            )
        )
        // Sample inside the image content area (below 60pt header, above bottom info labels).
        let centerTopSample = try pixelRGBA(in: longSnapshot, x: 126, y: 90)
        XCTAssertGreaterThan(centerTopSample.r, 200, "Long screenshot should show top (red) region via FillWidth + TopCenter")
        XCTAssertLessThan(centerTopSample.b, 40)

        // Edge-to-edge full width (no 6pt inner padding!): x=3 inside content area must also be red!
        let leftEdgeSample = try pixelRGBA(in: longSnapshot, x: 3, y: 90)
        XCTAssertGreaterThan(leftEdgeSample.r, 200, "Image card must render edge-to-edge without 6pt inner padding")

        // 2) Fully transparent PNG must reveal the #E2E2E2 / #FFFFFF checkerboard underneath in dark mode too.
        let transparentImage = makeSolidRGBAImage(width: 200, height: 200, r: 0, g: 0, b: 0, a: 0)
        let alphaCard = makeImageCard(id: 2, width: 200, height: 200, sizeBytes: 4096)
        let alphaRow = makeRowView(card: alphaCard, metrics: metrics)
        let darkAlphaSnapshot = try XCTUnwrap(
            alphaRow.renderDragSnapshotImage(
                colorScheme: .dark,
                displayScale: 1.0,
                loadedThumbnail: transparentImage,
                isAnimatedImage: false
            )
        )
        let checkerA = try pixelRGBA(in: darkAlphaSnapshot, x: 2, y: 62)
        let checkerB = try pixelRGBA(in: darkAlphaSnapshot, x: 7, y: 62)
        // One tile is ~226 (#E2E2E2) and the adjacent 5pt tile is ~255 (#FFFFFF), proving checkerboard visibility in dark mode.
        XCTAssertGreaterThan(max(checkerA.r, checkerB.r), 245)
        XCTAssertLessThan(min(checkerA.r, checkerB.r), 235)
        XCTAssertGreaterThan(min(checkerA.r, checkerB.r), 215)
    }

    @MainActor
    func testCenteredFlowLayoutWrapsNarrowChipRowsWithoutClipping() {
        let layout = CenteredFlowLayout(horizontalSpacing: 4, verticalSpacing: 4)
        let view = layout {
            Color.red.frame(width: 80, height: 20)
            Color.green.frame(width: 90, height: 20)
            Color.blue.frame(width: 80, height: 20)
        }
        .frame(width: 180)

        let renderer = ImageRenderer(content: view)
        renderer.scale = 1.0
        let cg = renderer.cgImage
        XCTAssertNotNil(cg)
        // Row 1: 80 + 4 + 90 = 174 <= 180; Row 2: 80 -> total height = 20 + 4 + 20 = 44.
        XCTAssertEqual(cg?.height, 44)
    }

    // MARK: - Helpers

    private func makeImageCard(id: Int64, width: UInt32, height: UInt32, sizeBytes: Int64) -> PasteCardViewModel {
        PasteCardViewModel(
            id: id,
            createdAtMs: 1_700_000_000_000,
            kind: .image,
            preview: "",
            title: "Image",
            sourceApp: nil,
            sourceIconPath: nil,
            thumbnailPath: "/nonexistent/parity-\(id).png",
            colorArgb: nil,
            fileCount: 1,
            charCount: nil,
            urlTitle: nil,
            urlRaw: nil,
            primaryFileName: "parity-\(id).png",
            primaryFilePath: nil,
            externalFolderName: nil,
            isRefFiles: false,
            imageWidth: width,
            imageHeight: height,
            richBackgroundArgb: nil,
            richPreviewHtml: nil,
            richPreviewRtf: nil,
            sizeBytes: sizeBytes,
            favorite: false,
            isRemote: false,
            isLoading: false
        )
    }

    @MainActor
    private func makeRowView(card: PasteCardViewModel, metrics: SearchWindowMetrics) -> PasteCardRowView {
        PasteCardRowView(
            card: card,
            index: 0,
            metrics: metrics,
            isSelected: false,
            showTop9: false,
            relativeTime: "",
            tags: [],
            onSelect: {},
            onDoubleTap: {},
            onCopy: {},
            onPaste: { _ in },
            onOpenDetail: {},
            onToggleTag: { _ in },
            onDelete: {}
        )
    }

    private func makeSolidCGImage(width: Int, height: Int, r: UInt8, g: UInt8, b: UInt8, a: UInt8) throws -> CGImage {
        var bytes = [UInt8](repeating: 0, count: width * height * 4)
        for idx in stride(from: 0, to: bytes.count, by: 4) {
            bytes[idx] = r
            bytes[idx + 1] = g
            bytes[idx + 2] = b
            bytes[idx + 3] = a
        }
        let colorSpace = CGColorSpace(name: CGColorSpace.sRGB) ?? CGColorSpaceCreateDeviceRGB()
        let cg: CGImage? = bytes.withUnsafeMutableBytes { buf in
            guard let ctx = CGContext(
                data: buf.baseAddress,
                width: width,
                height: height,
                bitsPerComponent: 8,
                bytesPerRow: width * 4,
                space: colorSpace,
                bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
            ) else {
                return nil
            }
            return ctx.makeImage()
        }
        return try XCTUnwrap(cg)
    }

    private func makeSolidRGBAImage(width: Int, height: Int, r: UInt8, g: UInt8, b: UInt8, a: UInt8) -> NSImage {
        let cg = try! makeSolidCGImage(width: width, height: height, r: r, g: g, b: b, a: a)
        return NSImage(cgImage: cg, size: NSSize(width: width, height: height))
    }

    private func makeSplitVerticalImage(
        width: Int,
        height: Int,
        topColor: NSColor,
        bottomColor: NSColor
    ) -> NSImage {
        let image = NSImage(size: NSSize(width: width, height: height))
        image.lockFocus()
        // AppKit lockFocus uses bottom-left origin: y in [height/2, height] is top visually.
        bottomColor.setFill()
        NSRect(x: 0, y: 0, width: width, height: height / 2).fill()
        topColor.setFill()
        NSRect(x: 0, y: height / 2, width: width, height: height - height / 2).fill()
        image.unlockFocus()
        return image
    }

    private func writeSolidJPEG(width: Int, height: Int, orientation: Int, to url: URL) throws {
        let cg = try makeSolidCGImage(width: width, height: height, r: 40, g: 120, b: 220, a: 255)
        let dest = try XCTUnwrap(CGImageDestinationCreateWithURL(url as CFURL, UTType.jpeg.identifier as CFString, 1, nil))
        let props: [CFString: Any] = [kCGImagePropertyOrientation: orientation]
        CGImageDestinationAddImage(dest, cg, props as CFDictionary)
        XCTAssertTrue(CGImageDestinationFinalize(dest))
    }

    private func writeTwoFrameGIF(
        width: Int,
        height: Int,
        firstDelaySeconds: Double,
        secondDelaySeconds: Double,
        to url: URL
    ) throws {
        let frame0 = try makeSolidCGImage(width: width, height: height, r: 255, g: 0, b: 0, a: 255)
        let frame1 = try makeSolidCGImage(width: width, height: height, r: 0, g: 0, b: 255, a: 255)
        let dest = try XCTUnwrap(CGImageDestinationCreateWithURL(url as CFURL, UTType.gif.identifier as CFString, 2, nil))
        let gifProps: [CFString: Any] = [
            kCGImagePropertyGIFDictionary: [kCGImagePropertyGIFLoopCount: 0],
        ]
        CGImageDestinationSetProperties(dest, gifProps as CFDictionary)
        let frame0Props: [CFString: Any] = [
            kCGImagePropertyGIFDictionary: [kCGImagePropertyGIFUnclampedDelayTime: firstDelaySeconds],
        ]
        let frame1Props: [CFString: Any] = [
            kCGImagePropertyGIFDictionary: [kCGImagePropertyGIFUnclampedDelayTime: secondDelaySeconds],
        ]
        CGImageDestinationAddImage(dest, frame0, frame0Props as CFDictionary)
        CGImageDestinationAddImage(dest, frame1, frame1Props as CFDictionary)
        XCTAssertTrue(CGImageDestinationFinalize(dest))
    }

    private func pixelRGBA(
        in image: NSImage,
        x: Int,
        y: Int
    ) throws -> (r: UInt8, g: UInt8, b: UInt8, a: UInt8) {
        let cg = try XCTUnwrap(image.cgImage(forProposedRect: nil, context: nil, hints: nil))
        let width = cg.width
        let height = cg.height
        XCTAssertTrue((0 ..< width).contains(x), "x=\(x) out of bounds \(width)")
        XCTAssertTrue((0 ..< height).contains(y), "y=\(y) out of bounds \(height)")
        var bytes = [UInt8](repeating: 0, count: width * height * 4)
        let colorSpace = CGColorSpace(name: CGColorSpace.sRGB) ?? CGColorSpaceCreateDeviceRGB()
        let ctx = try XCTUnwrap(CGContext(
            data: &bytes,
            width: width,
            height: height,
            bitsPerComponent: 8,
            bytesPerRow: width * 4,
            space: colorSpace,
            bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
        ))
        ctx.draw(cg, in: CGRect(x: 0, y: 0, width: width, height: height))
        // CGBitmapContext row 0 is the visual top row of the CGImage.
        let offset = (y * width + x) * 4
        return (bytes[offset], bytes[offset + 1], bytes[offset + 2], bytes[offset + 3])
    }
}
