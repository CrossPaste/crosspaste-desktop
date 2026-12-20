import AppKit
import CrossPasteCore
import XCTest

final class CrossPasteIconTests: XCTestCase {
    func testAllMonochromeIconsParseIntoNonEmptyNormalizedPaths() {
        var fillCount = 0
        var strokeCount = 0
        var multicolorCount = 0

        for icon in CrossPasteIcon.allCases {
            switch icon.renderMode {
            case let .monochromeFill(layers):
                fillCount += 1
                XCTAssertFalse(layers.isEmpty, "Expected at least one fill layer for \(icon.rawValue)")
                for layer in layers {
                    let path = SVGPathParser.parse(layer.pathData)
                    XCTAssertFalse(path.isEmpty, "Expected non-empty path for \(icon.rawValue)")
                    let bounds = path.boundingBoxOfPath
                    XCTAssertGreaterThan(bounds.width, 0, "Expected non-zero width for \(icon.rawValue)")
                    XCTAssertGreaterThan(bounds.height, 0, "Expected non-zero height for \(icon.rawValue)")
                    XCTAssertGreaterThanOrEqual(bounds.minX, -1.0, "Normalized minX out of range for \(icon.rawValue)")
                    XCTAssertGreaterThanOrEqual(bounds.minY, -1.0, "Normalized minY out of range for \(icon.rawValue)")
                    XCTAssertLessThanOrEqual(bounds.maxX, 25.0, "Normalized maxX out of range for \(icon.rawValue)")
                    XCTAssertLessThanOrEqual(bounds.maxY, 25.0, "Normalized maxY out of range for \(icon.rawValue)")
                }

            case let .monochromeStroke(pathData, strokeWidth):
                strokeCount += 1
                XCTAssertGreaterThan(strokeWidth, 0, "Expected positive stroke width for \(icon.rawValue)")
                let path = SVGPathParser.parse(pathData)
                XCTAssertFalse(path.isEmpty, "Expected non-empty stroke path for \(icon.rawValue)")

            case let .multicolor(svgMarkup):
                multicolorCount += 1
                XCTAssertTrue(svgMarkup.contains("<svg"), "Expected SVG markup for \(icon.rawValue)")
            }
        }

        XCTAssertGreaterThanOrEqual(fillCount, 100)
        XCTAssertEqual(strokeCount, 5)
        XCTAssertEqual(multicolorCount, 6)
        XCTAssertEqual(fillCount + strokeCount + multicolorCount, CrossPasteIcon.allCases.count)
    }

    func testMaterialRoundedAndFilledVariantsAreDistinct() {
        XCTAssertNotEqual(CrossPasteIcon.pushPin.renderMode, CrossPasteIcon.pushPinFilled.renderMode)
        XCTAssertNotEqual(CrossPasteIcon.info.renderMode, CrossPasteIcon.infoFilled.renderMode)
        XCTAssertNotEqual(CrossPasteIcon.warning.renderMode, CrossPasteIcon.warningFilled.renderMode)
    }

    func testNSImageRenderingForMonochromeAndMulticolorIcons() {
        let searchImg = CrossPasteIcon.search.nsImage(size: 20)
        XCTAssertNotNil(searchImg)
        XCTAssertTrue(searchImg?.isTemplate == true)
        XCTAssertEqual(searchImg?.size, NSSize(width: 20, height: 20))

        let tinted = CrossPasteIcon.pushPinFilled.nsImage(size: 16, tintColor: .systemBlue)
        XCTAssertNotNil(tinted)
        XCTAssertTrue(tinted?.isTemplate == false)

        let strokeImg = CrossPasteIcon.layout.nsImage(size: 18)
        XCTAssertNotNil(strokeImg)
        XCTAssertTrue(strokeImg?.isTemplate == true)

        let logoImg = CrossPasteIcon.appLogo.nsImage(size: 24)
        XCTAssertNotNil(logoImg, "Multicolor SVG should render on macOS")
    }

    func testFillRuleRenderingForEvenOddAndNonZeroIcons() throws {
        // iPad and iPhone use fill-rule="evenodd" for the inner notch/speaker cutout.
        if case let .monochromeFill(layers) = CrossPasteIcon.deviceIpad.renderMode {
            XCTAssertEqual(layers.map(\.evenOdd), [true])
        } else {
            XCTFail("Expected monochromeFill for deviceIpad")
        }
        if case let .monochromeFill(layers) = CrossPasteIcon.deviceHarmony.renderMode {
            XCTAssertEqual(layers.map(\.evenOdd), [true, false])
        } else {
            XCTFail("Expected monochromeFill for deviceHarmony")
        }
        if case let .monochromeFill(layers) = CrossPasteIcon.linkOff.renderMode {
            XCTAssertEqual(layers.map(\.evenOdd), [false])
        } else {
            XCTFail("Expected monochromeFill for linkOff")
        }

        // Render iPad at 96x96 (scale 4x from 24x24): cutout is at x=10.5..13.5, y=7..8.5 -> center (48, 31).
        let ipadImg = try XCTUnwrap(CrossPasteIcon.deviceIpad.nsImage(size: 96, tintColor: .black))
        let rep = try renderToBitmap(ipadImg, width: 96, height: 96)
        let cutoutAlpha = rep.colorAt(x: 48, y: 31)?.alphaComponent ?? 1.0
        let bodyAlpha = rep.colorAt(x: 48, y: 60)?.alphaComponent ?? 0.0
        XCTAssertLessThan(cutoutAlpha, 0.1, "iPad evenodd cutout should remain transparent")
        XCTAssertGreaterThan(bodyAlpha, 0.9, "iPad body should be opaque")
    }

    func testMulticolorAppKitImagePreservesAspectRatio() throws {
        // brandWeibo source viewBox is 50.497 x 40.648 (~1.242 aspect ratio).
        // In a 96x96 canvas, aspect-fit height should be ~77px, never stretched to 96px.
        let weiboImg = try XCTUnwrap(CrossPasteIcon.brandWeibo.nsImage(size: 96))
        let rep = try renderToBitmap(weiboImg, width: 96, height: 96)

        var minX = 96, maxX = -1, minY = 96, maxY = -1
        for y in 0..<96 {
            for x in 0..<96 {
                if let c = rep.colorAt(x: x, y: y), c.alphaComponent > 0.05 {
                    minX = min(minX, x)
                    maxX = max(maxX, x)
                    minY = min(minY, y)
                    maxY = max(maxY, y)
                }
            }
        }
        let drawnWidth = maxX - minX + 1
        let drawnHeight = maxY - minY + 1
        XCTAssertGreaterThan(drawnWidth, 85)
        XCTAssertLessThan(drawnHeight, 85, "Non-square multicolor icon must not be stretched to a 96x96 square")
        let aspect = Double(drawnWidth) / Double(drawnHeight)
        XCTAssertEqual(aspect, 50.497 / 40.648, accuracy: 0.12)
    }

    private func renderToBitmap(_ image: NSImage, width: Int, height: Int) throws -> NSBitmapImageRep {
        let rep = try XCTUnwrap(
            NSBitmapImageRep(
                bitmapDataPlanes: nil,
                pixelsWide: width,
                pixelsHigh: height,
                bitsPerSample: 8,
                samplesPerPixel: 4,
                hasAlpha: true,
                isPlanar: false,
                colorSpaceName: .deviceRGB,
                bytesPerRow: 0,
                bitsPerPixel: 0
            )
        )
        NSGraphicsContext.saveGraphicsState()
        defer { NSGraphicsContext.restoreGraphicsState() }
        NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
        image.draw(in: NSRect(x: 0, y: 0, width: width, height: height))
        return rep
    }
}
