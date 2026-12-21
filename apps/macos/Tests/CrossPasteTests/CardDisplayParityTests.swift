import AppKit
import CrossPasteCore
import CrossPasteFFI
import SwiftUI
import XCTest

final class CardDisplayParityTests: XCTestCase {
    // MARK: - Color Hex Formatting (1:1 with PasteColor.toHexString)

    func testKotlinColorHexStringAlwaysOutputsEightDigitRgbaUppercase() {
        let opaqueOrange = Int32(bitPattern: 0xFFFF_8000)
        XCTAssertEqual(ColorFormatting.kotlinColorHexString(fromArgb: opaqueOrange), "#FF8000FF")

        let halfAlphaBlue = Int32(bitPattern: 0x801A_2B3C)
        XCTAssertEqual(ColorFormatting.kotlinColorHexString(fromArgb: halfAlphaBlue), "#1A2B3C80")

        let transparentBlack = Int32(bitPattern: 0x0000_0000)
        XCTAssertEqual(ColorFormatting.kotlinColorHexString(fromArgb: transparentBlack), "#00000000")

        let pureWhite = Int32(bitPattern: 0xFFFF_FFFF)
        XCTAssertEqual(ColorFormatting.kotlinColorHexString(fromArgb: pureWhite), "#FFFFFFFF")
    }

    @MainActor
    func testCardDragProviderDeliversRgbaHexOrderForColorCards() {
        func makeColorCard(id: Int64, argb: UInt32, preview: String) -> PasteCardViewModel {
            PasteCardViewModel(
                id: id,
                createdAtMs: 1_000,
                kind: .color,
                preview: preview,
                title: nil,
                sourceApp: nil,
                sourceIconPath: nil,
                thumbnailPath: nil,
                colorArgb: Int32(bitPattern: argb),
                fileCount: nil,
                charCount: nil,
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
        }

        let opaque = makeColorCard(id: 101, argb: 0xFF33_6699, preview: "#336699FF")
        let translucent = makeColorCard(id: 102, argb: 0x8033_6699, preview: "#33669980")

        let opaqueItems = CardDragProvider.makeDraggingItems(
            for: opaque,
            cachedMultiFileURLs: [],
            loadDetailAsync: { $0(nil) },
            at: NSPoint(x: 50, y: 50)
        )
        let opaqueWriter = opaqueItems.first?.item as? NSPasteboardItem
        XCTAssertEqual(opaqueWriter?.string(forType: .string), "#336699FF")

        let translucentItems = CardDragProvider.makeDraggingItems(
            for: translucent,
            cachedMultiFileURLs: [],
            loadDetailAsync: { $0(nil) },
            at: NSPoint(x: 50, y: 50)
        )
        let translucentWriter = translucentItems.first?.item as? NSPasteboardItem
        XCTAssertEqual(translucentWriter?.string(forType: .string), "#33669980")
    }

    // MARK: - CardColorAccessibility (1:1 with ColorAccessibility.kt + RichTextSidePreviewView.kt)

    func testColorAccessibilityLuminanceAndBestTextColorMatchKotlin() {
        XCTAssertEqual(CardColorAccessibility.relativeLuminance(argb: 0xFF00_0000), 0.0, accuracy: 0.0001)
        XCTAssertEqual(CardColorAccessibility.relativeLuminance(argb: 0xFFFF_FFFF), 1.0, accuracy: 0.0001)
        XCTAssertTrue(CardColorAccessibility.isDarkColor(argb: 0xFF1E_1E1E))
        XCTAssertFalse(CardColorAccessibility.isDarkColor(argb: 0xFFF5_F5F5))

        // Standard light and dark backgrounds pick pure black / pure white.
        XCTAssertEqual(
            CardColorAccessibility.bestTextColorArgb(forBackgroundArgb: 0xFFFF_FFFF),
            CardColorAccessibility.blackArgb
        )
        XCTAssertEqual(
            CardColorAccessibility.bestTextColorArgb(forBackgroundArgb: 0xFF10_1010),
            CardColorAccessibility.whiteArgb
        )

        // Mid-luminance gray (~0.45 luminance, #B4B4B4): contrast with black > 4.5 (10.0:1), with white < 4.5.
        let midLightGray: UInt32 = 0xFFB4_B4B4
        let lum = CardColorAccessibility.relativeLuminance(argb: midLightGray)
        XCTAssertTrue(lum >= 0.4 && lum <= 0.6, "Expected luminance in [0.4, 0.6], got \(lum)")
        XCTAssertEqual(
            CardColorAccessibility.bestTextColorArgb(forBackgroundArgb: midLightGray),
            CardColorAccessibility.blackArgb
        )
    }

    func testResolveRichTextColorsMatchesKotlinThemePolarityAndAlphaCompositing() {
        let lightTheme = CrossPasteTheme.resolve(themeMode: .light, systemColorScheme: .light)
        let darkTheme = CrossPasteTheme.resolve(themeMode: .dark, systemColorScheme: .dark)

        // No background or alpha == 0 falls back to theme background + onBackground.
        let lightDefault = CardColorAccessibility.resolveRichTextColors(richBackgroundArgb: nil, theme: lightTheme)
        XCTAssertEqual(lightDefault.backgroundArgb, lightTheme.palette.scheme.background)
        XCTAssertEqual(lightDefault.textArgb, lightTheme.palette.scheme.onBackground)

        let transparentBg = CardColorAccessibility.resolveRichTextColors(
            richBackgroundArgb: Int32(bitPattern: 0x00FF_0000),
            theme: darkTheme
        )
        XCTAssertEqual(transparentBg.backgroundArgb, darkTheme.palette.scheme.background)
        XCTAssertEqual(transparentBg.textArgb, darkTheme.palette.scheme.onBackground)

        // Dark extracted background inside a light theme inverts text to light theme's `background`.
        let darkCodeInLight = CardColorAccessibility.resolveRichTextColors(
            richBackgroundArgb: Int32(bitPattern: 0xFF1E_1E1E),
            theme: lightTheme
        )
        XCTAssertEqual(darkCodeInLight.backgroundArgb, 0xFF1E_1E1E)
        XCTAssertEqual(darkCodeInLight.textArgb, lightTheme.palette.scheme.background)

        // Same dark extracted background inside a dark theme keeps `onBackground`.
        let darkCodeInDark = CardColorAccessibility.resolveRichTextColors(
            richBackgroundArgb: Int32(bitPattern: 0xFF1E_1E1E),
            theme: darkTheme
        )
        XCTAssertEqual(darkCodeInDark.backgroundArgb, 0xFF1E_1E1E)
        XCTAssertEqual(darkCodeInDark.textArgb, darkTheme.palette.scheme.onBackground)

        // Translucent background is alpha-composited over theme background to produce an opaque color.
        let translucent = CardColorAccessibility.resolveRichTextColors(
            richBackgroundArgb: Int32(bitPattern: 0x8000_0000),
            theme: lightTheme
        )
        XCTAssertEqual((translucent.backgroundArgb >> 24) & 0xFF, 0xFF)
        XCTAssertNotEqual(translucent.backgroundArgb, 0xFF00_0000)
        XCTAssertNotEqual(translucent.backgroundArgb, lightTheme.palette.scheme.background)
    }

    // MARK: - UrlMiddleEllipsisFormatter (1:1 with Kotlin UrlUtils.kt)

    func testUrlSchemeStrippingAndMiddleEllipsis() {
        XCTAssertEqual(
            UrlMiddleEllipsisFormatter.removeUrlScheme("https://crosspaste.com/docs/intro"),
            "crosspaste.com/docs/intro"
        )
        XCTAssertEqual(
            UrlMiddleEllipsisFormatter.removeUrlScheme("http://example.org:8080/a"),
            "example.org:8080/a"
        )
        XCTAssertEqual(
            UrlMiddleEllipsisFormatter.removeUrlScheme("crosspaste.com/no-scheme"),
            "crosspaste.com/no-scheme"
        )

        let formatter = UrlMiddleEllipsisFormatter(countLimit: 32)
        let font = NSFont.systemFont(ofSize: 12, weight: .regular)

        // Short URL stays intact without ellipsis.
        let shortFormatted = formatter.format(
            url: "https://crosspaste.com/docs",
            maxLines: 2,
            availableWidth: 236,
            font: font
        )
        XCTAssertEqual(shortFormatted, "crosspaste.com/docs")

        // Single-line long URL keeps host prefix + middle ellipsis + trailing segment.
        let longUrl = "https://github.com/CrossPaste/crosspaste-native-desktop/pull/132/files#diff-abcdefgh1234567890"
        let singleLine = formatter.format(
            url: longUrl,
            maxLines: 1,
            availableWidth: 236,
            font: font
        )
        XCTAssertTrue(singleLine.contains("…"), "Expected middle ellipsis in: \(singleLine)")
        XCTAssertTrue(singleLine.hasPrefix("github.com/"), "Expected host prefix in: \(singleLine)")
        XCTAssertTrue(singleLine.hasSuffix("7890"), "Expected trailing suffix in: \(singleLine)")

        // Two-line long URL preserves more context than single-line and keeps both prefix & suffix.
        let veryLongUrl = "https://docs.crosspaste.com/en/guides/clipboard/synchronization/architecture/deep/nested/path/with/many/segments/final-endpoint.html"
        let twoLine = formatter.format(
            url: veryLongUrl,
            maxLines: 2,
            availableWidth: 236,
            font: font
        )
        let oneLineSame = formatter.format(
            url: veryLongUrl,
            maxLines: 1,
            availableWidth: 236,
            font: font
        )
        XCTAssertTrue(twoLine.contains("…"))
        XCTAssertTrue(twoLine.hasPrefix("docs.crosspaste.com/"))
        XCTAssertTrue(twoLine.hasSuffix(".html"))
        XCTAssertGreaterThan(twoLine.count, oneLineSame.count)

        // CJK + emoji URL handles grapheme boundaries cleanly at card width (236 pt).
        let unicodeUrl = "https://example.com/文档/剪贴板/测试/🚀🎉/非常非常长的路径名称/结尾文件名.md"
        let unicodeSingle = formatter.format(
            url: unicodeUrl,
            maxLines: 1,
            availableWidth: 236,
            font: font
        )
        XCTAssertTrue(unicodeSingle.contains("…"))
        XCTAssertTrue(unicodeSingle.hasPrefix("example.com/"))
        XCTAssertTrue(unicodeSingle.hasSuffix(".md"))
    }

    // MARK: - FileCardDisplayInfo & FileCardMetadataCache (1:1 with FileBottomSolid.kt)

    func testFileCardDisplayInfoMatchesKotlinSingleFolderAndMultiFileRules() {
        let inFolder: (String) -> String = { "In \($0)" }

        // Single regular file with stat metadata.
        let singleFile = FileCardDisplayInfo.resolve(
            fileCount: 1,
            primaryFileName: "report.pdf",
            primaryFilePath: "/tmp/report.pdf",
            preview: "report.pdf",
            externalFolderName: nil,
            fallbackSizeBytes: 0,
            metadata: FileCardMetadata(isDirectory: false, fileSizeBytes: 1536),
            folderLabel: "Folder",
            inFolderFormatter: inFolder
        )
        XCTAssertEqual(singleFile.title, "report.pdf")
        XCTAssertEqual(singleFile.subtitle, "1.5 KB")

        // Single regular file with external folder composes "In <folder> · <size>".
        let singleExternal = FileCardDisplayInfo.resolve(
            fileCount: 1,
            primaryFileName: "report.pdf",
            primaryFilePath: "/Users/test/Downloads/report.pdf",
            preview: "report.pdf",
            externalFolderName: "Downloads",
            fallbackSizeBytes: 1024 * 1024,
            metadata: nil,
            folderLabel: "Folder",
            inFolderFormatter: inFolder
        )
        XCTAssertEqual(singleExternal.title, "report.pdf")
        XCTAssertEqual(singleExternal.subtitle, "In Downloads · 1 MB")

        // Single folder shows localized "Folder" instead of byte size.
        let singleFolder = FileCardDisplayInfo.resolve(
            fileCount: 1,
            primaryFileName: "Projects",
            primaryFilePath: "/Users/test/Projects",
            preview: "Projects",
            externalFolderName: "Desktop",
            fallbackSizeBytes: 4096,
            metadata: FileCardMetadata(isDirectory: true, fileSizeBytes: nil),
            folderLabel: "Folder",
            inFolderFormatter: inFolder
        )
        XCTAssertEqual(singleFolder.title, "Projects")
        XCTAssertEqual(singleFolder.subtitle, "In Desktop · Folder")

        // Multiple files omit title (showing comma-joined list across 2 lines in subtitle).
        let multiFile = FileCardDisplayInfo.resolve(
            fileCount: 3,
            primaryFileName: "a.txt",
            primaryFilePath: "/tmp/a.txt",
            preview: "a.txt, b.txt, c.txt",
            externalFolderName: "Work",
            fallbackSizeBytes: 999,
            metadata: nil,
            folderLabel: "Folder",
            inFolderFormatter: inFolder
        )
        XCTAssertNil(multiFile.title)
        XCTAssertEqual(multiFile.subtitle, "In Work · a.txt, b.txt, c.txt")
    }

    func testFileCardMetadataCacheReadsRealFileAndDirectoryOffMainThread() throws {
        let tmpDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("crosspaste-file-meta-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: tmpDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tmpDir) }

        let fileUrl = tmpDir.appendingPathComponent("sample.bin")
        try Data(repeating: 0xAB, count: 2048).write(to: fileUrl)

        let cache = FileCardMetadataCache(countLimit: 16)
        let fileExp = expectation(description: "Read file metadata")
        let dirExp = expectation(description: "Read directory metadata")

        cache.loadMetadata(forCardId: 1, path: fileUrl.path) { metadata in
            XCTAssertEqual(metadata, FileCardMetadata(isDirectory: false, fileSizeBytes: 2048))
            XCTAssertEqual(cache.cachedMetadata(forCardId: 1, path: fileUrl.path), metadata)
            fileExp.fulfill()
        }

        cache.loadMetadata(forCardId: 2, path: tmpDir.path) { metadata in
            XCTAssertEqual(metadata, FileCardMetadata(isDirectory: true, fileSizeBytes: nil))
            XCTAssertEqual(cache.cachedMetadata(forCardId: 2, path: tmpDir.path), metadata)
            dirExp.fulfill()
        }

        wait(for: [fileExp, dirExp], timeout: 5.0)
    }

    func testFileCardMetadataCacheRefreshesWhenSamePathIsRecopiedWithNewCardId() throws {
        let tmpDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("crosspaste-file-meta-recopy-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: tmpDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tmpDir) }

        let targetUrl = tmpDir.appendingPathComponent("clip.mp4")
        let cache = FileCardMetadataCache(countLimit: 16)

        // 1) Initial 1 KiB file copied as card 10.
        try Data(repeating: 0x11, count: 1024).write(to: targetUrl)
        let firstExp = expectation(description: "Initial 1 KiB file")
        cache.loadMetadata(forCardId: 10, path: targetUrl.path) { metadata in
            XCTAssertEqual(metadata, FileCardMetadata(isDirectory: false, fileSizeBytes: 1024))
            firstExp.fulfill()
        }
        wait(for: [firstExp], timeout: 5.0)

        // 2) Overwrite with 8 KiB file and re-copy as card 11.
        try Data(repeating: 0x22, count: 8192).write(to: targetUrl)
        let secondExp = expectation(description: "Overwritten 8 KiB file")
        cache.loadMetadata(forCardId: 11, path: targetUrl.path) { metadata in
            XCTAssertEqual(metadata, FileCardMetadata(isDirectory: false, fileSizeBytes: 8192))
            secondExp.fulfill()
        }
        wait(for: [secondExp], timeout: 5.0)

        // 3) Replace path with a directory and re-copy as card 12.
        try FileManager.default.removeItem(at: targetUrl)
        try FileManager.default.createDirectory(at: targetUrl, withIntermediateDirectories: true)
        let thirdExp = expectation(description: "Replaced by directory")
        cache.loadMetadata(forCardId: 12, path: targetUrl.path) { metadata in
            XCTAssertEqual(metadata, FileCardMetadata(isDirectory: true, fileSizeBytes: nil))
            thirdExp.fulfill()
        }
        wait(for: [thirdExp], timeout: 5.0)
    }

    // MARK: - BottomGradientView & RichTextPreviewCache

    func testBottomGradientViewPreservesKotlinColorAndProtectsMidGrayContrast() {
        let lightColor = BottomGradientView.resolvedTextColor(forBackgroundArgb: 0xFFFF_FFFF)
        let darkColor = BottomGradientView.resolvedTextColor(forBackgroundArgb: 0xFF1C_1B1F)
        let expectedDefault = Color(argb: BottomGradientView.defaultTextArgb)
        XCTAssertEqual(lightColor, expectedDefault)
        XCTAssertEqual(darkColor, expectedDefault)

        // Mid-gray (#808080, luminance ~0.216) switches to higher-contrast ink so label stays legible.
        let midGrayColor = BottomGradientView.resolvedTextColor(forBackgroundArgb: 0xFF80_8080)
        XCTAssertNotEqual(midGrayColor, expectedDefault)
    }

    func testRichTextPreviewCacheAppliesDefaultTextColorFontFamilySizeAndPreservesExplicitRtfStyles() {
        let cache = RichTextPreviewCache()
        let defaultExp = expectation(description: "Unstyled RTF adopts preview font, size, default ink, and bold trait")
        let unstyledRtf = #"{\rtf1\ansi {\b Bold} and plain RTF body}"#
        let lightInk = Int32(bitPattern: 0xFFF0_F0F0)

        cache.loadAttributedString(
            cacheKey: "rtf-parity-default-menlo",
            html: nil,
            rtf: unstyledRtf,
            fontSize: 14,
            fontFamily: "Menlo",
            defaultTextColorArgb: lightInk
        ) { attributed in
            guard let attributed else {
                XCTFail("Expected non-nil attributed string")
                defaultExp.fulfill()
                return
            }
            XCTAssertTrue(attributed.string.contains("Bold and plain RTF body"))
            let boldFont = attributed.attribute(.font, at: 0, effectiveRange: nil) as? NSFont
            XCTAssertEqual(boldFont?.familyName, "Menlo")
            XCTAssertEqual(boldFont?.pointSize ?? 0, 14, accuracy: 0.1)
            XCTAssertTrue(boldFont?.fontDescriptor.symbolicTraits.contains(.bold) ?? false)

            let plainIdx = (attributed.string as NSString).range(of: "plain").location
            let plainFont = attributed.attribute(.font, at: plainIdx, effectiveRange: nil) as? NSFont
            XCTAssertEqual(plainFont?.familyName, "Menlo")
            XCTAssertEqual(plainFont?.pointSize ?? 0, 14, accuracy: 0.1)
            XCTAssertFalse(plainFont?.fontDescriptor.symbolicTraits.contains(.bold) ?? true)

            let fg = attributed.attribute(.foregroundColor, at: 0, effectiveRange: nil) as? NSColor
            let srgb = fg?.usingColorSpace(.sRGB)
            XCTAssertNotNil(srgb)
            if let srgb {
                XCTAssertEqual(srgb.redComponent, 240.0 / 255.0, accuracy: 0.02)
                XCTAssertEqual(srgb.greenComponent, 240.0 / 255.0, accuracy: 0.02)
                XCTAssertEqual(srgb.blueComponent, 240.0 / 255.0, accuracy: 0.02)
            }
            let para = attributed.attribute(.paragraphStyle, at: 0, effectiveRange: nil) as? NSParagraphStyle
            XCTAssertEqual(para?.lineHeightMultiple ?? 0, 1.25, accuracy: 0.01)
            defaultExp.fulfill()
        }

        let explicitExp = expectation(description: "Explicit RTF font table and font size are preserved")
        let explicitRtf = #"{\rtf1\ansi{\fonttbl\f0\fmodern Courier;}\f0\fs36 Explicit Courier}"#
        cache.loadAttributedString(
            cacheKey: "rtf-parity-explicit-courier",
            html: nil,
            rtf: explicitRtf,
            fontSize: 14,
            fontFamily: "Menlo",
            defaultTextColorArgb: lightInk
        ) { attributed in
            guard let attributed else {
                XCTFail("Expected non-nil attributed string")
                explicitExp.fulfill()
                return
            }
            let font = attributed.attribute(.font, at: 0, effectiveRange: nil) as? NSFont
            XCTAssertEqual(font?.familyName, "Courier")
            XCTAssertEqual(font?.pointSize ?? 0, 18, accuracy: 0.1)
            explicitExp.fulfill()
        }

        let mixedExp = expectation(description: "Mixed explicit heading size and default body size both resolve accurately")
        let mixedRtf = #"{\rtf1\ansi {\b\fs36 Heading}\par Normal body\par \plain Reset body}"#
        cache.loadAttributedString(
            cacheKey: "rtf-parity-mixed-sizes",
            html: nil,
            rtf: mixedRtf,
            fontSize: 14,
            fontFamily: "Menlo",
            defaultTextColorArgb: lightInk
        ) { attributed in
            guard let attributed else {
                XCTFail("Expected non-nil attributed string")
                mixedExp.fulfill()
                return
            }
            let ns = attributed.string as NSString
            let headingIdx = ns.range(of: "Heading").location
            let normalIdx = ns.range(of: "Normal body").location
            let resetIdx = ns.range(of: "Reset body").location
            XCTAssertNotEqual(headingIdx, NSNotFound)
            XCTAssertNotEqual(normalIdx, NSNotFound)
            XCTAssertNotEqual(resetIdx, NSNotFound)

            let headingFont = attributed.attribute(.font, at: headingIdx, effectiveRange: nil) as? NSFont
            XCTAssertEqual(headingFont?.familyName, "Menlo")
            XCTAssertEqual(headingFont?.pointSize ?? 0, 18, accuracy: 0.1)
            XCTAssertTrue(headingFont?.fontDescriptor.symbolicTraits.contains(.bold) ?? false)

            let normalFont = attributed.attribute(.font, at: normalIdx, effectiveRange: nil) as? NSFont
            XCTAssertEqual(normalFont?.familyName, "Menlo")
            XCTAssertEqual(normalFont?.pointSize ?? 0, 14, accuracy: 0.1)

            let resetFont = attributed.attribute(.font, at: resetIdx, effectiveRange: nil) as? NSFont
            XCTAssertEqual(resetFont?.familyName, "Menlo")
            XCTAssertEqual(resetFont?.pointSize ?? 0, 14, accuracy: 0.1)
            mixedExp.fulfill()
        }

        let explicit12Exp = expectation(description: "Explicit \\fs24 (12 pt) overrides injected default preview size")
        let explicit12Rtf = #"{\rtf1\ansi{\fonttbl\f0\fmodern Courier;}\f0\fs24 Explicit 12pt}"#
        cache.loadAttributedString(
            cacheKey: "rtf-parity-explicit-12pt",
            html: nil,
            rtf: explicit12Rtf,
            fontSize: 14,
            fontFamily: "Menlo",
            defaultTextColorArgb: lightInk
        ) { attributed in
            guard let attributed else {
                XCTFail("Expected non-nil attributed string")
                explicit12Exp.fulfill()
                return
            }
            let font = attributed.attribute(.font, at: 0, effectiveRange: nil) as? NSFont
            XCTAssertEqual(font?.familyName, "Courier")
            XCTAssertEqual(font?.pointSize ?? 0, 12, accuracy: 0.1)
            explicit12Exp.fulfill()
        }

        wait(for: [defaultExp, explicitExp, mixedExp, explicit12Exp], timeout: 5.0)
    }

    func testRtfTruncatorGuardsBinIntegerOverflowAndSeparatesHeaderFromBodyBudget() throws {
        // 1) P0 regression: huge/malformed \binN values in both body and skipped groups must return nil without overflowing.
        let intMax = "\(Int.max)"
        XCTAssertNil(RtfPreviewTruncator.truncateForPreview(#"{\rtf1\ansi \bin\#(intMax) Hello}"#))
        XCTAssertNil(RtfPreviewTruncator.truncateForPreview(#"{\rtf1\ansi{\pict\bin\#(intMax) }Hello}"#))
        XCTAssertNil(RtfPreviewTruncator.truncateForPreview(#"{\rtf1\ansi \bin99999999999999999999999999 Hello}"#))
        XCTAssertNil(RtfPreviewTruncator.truncateForPreview(#"{\rtf1\ansi \bin-5 Hello}"#))
        XCTAssertNil(RtfPreviewTruncator.truncateForPreview(#"{\rtf1\ansi \bin500 short}"#))

        // Valid \binN skips the exact binary bytes and keeps following body text.
        let validBin = try XCTUnwrap(RtfPreviewTruncator.truncateForPreview(#"{\rtf1\ansi \bin4 ABCDHello}"#))
        XCTAssertFalse(validBin.contains("ABCD"))
        XCTAssertTrue(validBin.contains("Hello"))

        // 2) P1 regression: a valid 56 KiB stylesheet (> 48 KiB body budget, <= 64 KiB header cap)
        //    must NOT starve the body down to a single character.
        var stylesheet = #"{\stylesheet"#
        for i in 0 ..< 1600 {
            stylesheet.append(#"{\s\#(i) StyleName\#(i) PaddingText;}"#)
        }
        stylesheet.append("}")
        XCTAssertGreaterThan(stylesheet.utf8.count, RtfPreviewTruncator.maxOutputBytes)
        XCTAssertLessThan(stylesheet.utf8.count, RtfPreviewTruncator.maxHeaderBytes)

        let bodySentence = "My complete sentence survives the stylesheet budget."
        let largeHeaderRtf = #"{\rtf1\ansi{\fonttbl\f0\fswiss Helvetica;}"# + stylesheet + #"\f0 "# + bodySentence + "}"
        let truncated = try XCTUnwrap(RtfPreviewTruncator.truncateForPreview(largeHeaderRtf))
        XCTAssertTrue(truncated.contains(bodySentence), "Expected full sentence in truncated RTF")

        let cache = RichTextPreviewCache()
        let exp = expectation(description: "Large stylesheet RTF renders complete body sentence")
        cache.loadAttributedString(
            cacheKey: "rtf-large-stylesheet-body",
            html: nil,
            rtf: largeHeaderRtf,
            fontSize: 14,
            fontFamily: nil,
            defaultTextColorArgb: Int32(bitPattern: 0xFF11_1111)
        ) { attributed in
            XCTAssertTrue(attributed?.string.contains(bodySentence) ?? false)
            exp.fulfill()
        }
        wait(for: [exp], timeout: 5.0)

        // Header exceeding 64 KiB or RTF with zero visible body chars returns nil (plain-text fallback).
        let hugeHeader = #"{\rtf1\ansi{\stylesheet"# + String(repeating: #"{\s0 aaaaaaaaaaaaaaaa;}"#, count: 3500) + "}Body}"
        XCTAssertNil(RtfPreviewTruncator.truncateForPreview(hugeHeader))
        XCTAssertNil(RtfPreviewTruncator.truncateForPreview(#"{\rtf1\ansi{\stylesheet{\s0 Normal;}}}"# + String(repeating: " ", count: 20_000)))
    }

    func testLargeTwoMiBRtfIsTruncatedOffMainThreadAndConvertsWithinPreviewBudget() throws {
        // Construct a ~2 MiB multi-paragraph styled RTF matching real large clipboard payloads.
        var rtf = #"{\rtf1\ansi{\fonttbl\f0\fswiss Helvetica;}{\colortbl;\red37\green99\blue235;}"#
        rtf.reserveCapacity(2_080_000)
        for i in 0 ..< 24_000 {
            rtf.append(#"\cf1 {\b Paragraph \#(i)}: styled body text with extra words for preview testing.\par "#)
        }
        rtf.append("}")
        XCTAssertGreaterThan(rtf.utf8.count, 1_900_000)
        XCTAssertLessThanOrEqual(rtf.utf8.count, RtfPreviewTruncator.maxInputBytes)

        // Payloads exceeding maxInputBytes cleanly return nil (plain-text fallback).
        let oversized = rtf + String(repeating: " ", count: 100_000)
        XCTAssertNil(RtfPreviewTruncator.truncateForPreview(oversized))

        let truncated = try XCTUnwrap(RtfPreviewTruncator.truncateForPreview(rtf))
        XCTAssertLessThan(truncated.utf8.count, RtfPreviewTruncator.maxOutputBytes)
        XCTAssertTrue(truncated.contains("Paragraph 0"))
        XCTAssertFalse(truncated.contains("Paragraph 23999"))

        // Embedded picture blobs are stripped before AppKit RTF import.
        let rtfWithPict = #"{\rtf1\ansi{\pict\pngblip "# + String(repeating: "AABBCCDD", count: 5000) + #"}Hello after pict}"#
        let strippedPict = try XCTUnwrap(RtfPreviewTruncator.truncateForPreview(rtfWithPict))
        XCTAssertFalse(strippedPict.contains(#"\pict"#))
        XCTAssertTrue(strippedPict.contains("Hello after pict"))

        let cache = RichTextPreviewCache()
        let exp = expectation(description: "Load bounded preview from 2 MiB RTF")
        let startTime = CFAbsoluteTimeGetCurrent()
        cache.loadAttributedString(
            cacheKey: "rtf-large-2mb-preview",
            html: nil,
            rtf: rtf,
            fontSize: 14,
            fontFamily: nil,
            defaultTextColorArgb: Int32(bitPattern: 0xFF11_1111)
        ) { nsAttr in
            guard let nsAttr else {
                XCTFail("Expected bounded preview attributed string for 2 MiB RTF")
                exp.fulfill()
                return
            }
            XCTAssertLessThanOrEqual((nsAttr.string as NSString).length, RtfPreviewTruncator.maxPreviewChars)
            XCTAssertTrue(nsAttr.string.contains("Paragraph 0"))
            XCTAssertFalse(nsAttr.string.contains("Paragraph 23999"))
            let convertStart = CFAbsoluteTimeGetCurrent()
            let swiftAttr = try? AttributedString(nsAttr, including: \.appKit)
            let convertMs = (CFAbsoluteTimeGetCurrent() - convertStart) * 1000.0
            XCTAssertNotNil(swiftAttr)
            XCTAssertLessThan(convertMs, 50.0, "Preview AttributedString conversion took \(convertMs) ms")
            let totalMs = (CFAbsoluteTimeGetCurrent() - startTime) * 1000.0
            XCTAssertLessThan(totalMs, 500.0, "Total 2 MiB RTF preview load took \(totalMs) ms")
            exp.fulfill()
        }
        wait(for: [exp], timeout: 5.0)
    }

    @MainActor
    func testRichTextSwiftUILineSpacingActuallyIncreasesRenderedHeight() throws {
        let baseFont = NSFont.systemFont(ofSize: 14, weight: .regular)
        let nsAttr = NSAttributedString(
            string: "Line One\nLine Two",
            attributes: [
                .font: baseFont,
                .foregroundColor: NSColor.black,
            ]
        )
        let swiftAttr = try AttributedString(nsAttr, including: \.appKit)

        let tightRenderer = ImageRenderer(
            content: Text(swiftAttr)
                .lineSpacing(0)
                .fixedSize()
        )
        tightRenderer.scale = 1.0
        let tightCG = try XCTUnwrap(tightRenderer.cgImage)

        let spacedRenderer = ImageRenderer(
            content: Text(swiftAttr)
                .lineSpacing(PasteCardRowView.richTextPreviewLineSpacing)
                .fixedSize()
        )
        spacedRenderer.scale = 1.0
        let spacedCG = try XCTUnwrap(spacedRenderer.cgImage)

        XCTAssertGreaterThanOrEqual(
            spacedCG.height - tightCG.height,
            3,
            "Expected .lineSpacing(\(PasteCardRowView.richTextPreviewLineSpacing)) to increase 2-line height (tight=\(tightCG.height), spaced=\(spacedCG.height))"
        )
    }

    // MARK: - Pixel / Snapshot Smoke Tests for All 6 Card Types

    @MainActor
    func testAllSixCardTypesRenderValidSnapshotsInLightAndDarkThemes() throws {
        let metrics = SearchWindowMetrics()
        let colorSchemes: [ColorScheme] = [.light, .dark]

        let cards: [(String, PasteCardViewModel, FileCardMetadata?, NSImage?)] = [
            (
                "text",
                makeCard(id: 101, kind: .text, preview: "Hello CrossPaste\nLine 2", charCount: 23),
                nil,
                nil
            ),
            (
                "html-dark-bg",
                makeCard(
                    id: 102,
                    kind: .html,
                    preview: "const x = 42;",
                    charCount: 13,
                    richBackgroundArgb: Int32(bitPattern: 0xFF1E_1E1E),
                    richPreviewHtml: "<p><b>const</b> x = 42;</p>"
                ),
                nil,
                nil
            ),
            (
                "rtf",
                makeCard(
                    id: 103,
                    kind: .rtf,
                    preview: "Styled RTF note",
                    charCount: 15,
                    richPreviewRtf: #"{\rtf1\ansi Styled RTF note}"#
                ),
                nil,
                nil
            ),
            (
                "color-opaque",
                makeCard(
                    id: 104,
                    kind: .color,
                    preview: "#336699",
                    colorArgb: Int32(bitPattern: 0xFF33_6699)
                ),
                nil,
                nil
            ),
            (
                "color-translucent",
                makeCard(
                    id: 105,
                    kind: .color,
                    preview: "#33669980",
                    colorArgb: Int32(bitPattern: 0x8033_6699)
                ),
                nil,
                nil
            ),
            (
                "url-fallback",
                makeCard(
                    id: 106,
                    kind: .url,
                    preview: "https://crosspaste.com/docs/guides/sync",
                    urlTitle: "CrossPaste Docs",
                    urlRaw: "https://crosspaste.com/docs/guides/sync"
                ),
                nil,
                nil
            ),
            (
                "file-single",
                makeCard(
                    id: 107,
                    kind: .file,
                    preview: "archive.zip",
                    fileCount: 1,
                    primaryFileName: "archive.zip",
                    primaryFilePath: "/tmp/archive.zip",
                    externalFolderName: "Downloads",
                    sizeBytes: 4096
                ),
                FileCardMetadata(isDirectory: false, fileSizeBytes: 4096),
                nil
            ),
            (
                "file-folder",
                makeCard(
                    id: 108,
                    kind: .file,
                    preview: "Workspace",
                    fileCount: 1,
                    primaryFileName: "Workspace",
                    primaryFilePath: "/tmp/Workspace"
                ),
                FileCardMetadata(isDirectory: true, fileSizeBytes: nil),
                nil
            ),
            (
                "file-multi",
                makeCard(
                    id: 109,
                    kind: .file,
                    preview: "one.txt, two.txt, three.txt",
                    fileCount: 3,
                    primaryFileName: "one.txt",
                    primaryFilePath: "/tmp/one.txt"
                ),
                nil,
                nil
            ),
            (
                "file-video-fallback",
                makeCard(
                    id: 110,
                    kind: .file,
                    preview: "demo.mp4",
                    fileCount: 1,
                    primaryFileName: "demo.mp4",
                    primaryFilePath: "/tmp/demo.mp4",
                    sizeBytes: 1_500_000
                ),
                FileCardMetadata(isDirectory: false, fileSizeBytes: 1_500_000),
                nil
            ),
        ]

        for scheme in colorSchemes {
            for (label, card, fileMeta, videoThumb) in cards {
                let row = makeRowView(card: card, metrics: metrics)
                let snapshot = row.renderDragSnapshotImage(
                    colorScheme: scheme,
                    displayScale: 1.0,
                    videoThumbnail: videoThumb,
                    fileMetadata: fileMeta
                )
                XCTAssertNotNil(snapshot, "Expected non-nil snapshot for \(label) (dark=\(scheme == .dark))")
                if let snapshot {
                    XCTAssertEqual(snapshot.size.width, metrics.cardSize, accuracy: 0.5)
                    XCTAssertEqual(snapshot.size.height, metrics.cardSize, accuracy: 0.5)
                }
            }
        }

        // Pixel assertion: HTML card with dark extracted background (#1E1E1E) keeps dark body in light theme.
        let darkHtmlCard = makeCard(
            id: 201,
            kind: .html,
            preview: "code",
            charCount: 4,
            richBackgroundArgb: Int32(bitPattern: 0xFF1E_1E1E)
        )
        let htmlSnap = try XCTUnwrap(
            makeRowView(card: darkHtmlCard, metrics: metrics)
                .renderDragSnapshotImage(colorScheme: .light, displayScale: 1.0)
        )
        let bodyPixel = try pixelRGBA(in: htmlSnap, x: 220, y: 120)
        XCTAssertLessThan(Int(bodyPixel.r), 60, "Expected dark extracted HTML background pixel, got \(bodyPixel)")
        XCTAssertLessThan(Int(bodyPixel.g), 60)
        XCTAssertLessThan(Int(bodyPixel.b), 60)

        // Pixel assertion: Color card renders opaque #336699 across content area.
        let colorCard = makeCard(
            id: 202,
            kind: .color,
            preview: "#336699",
            colorArgb: Int32(bitPattern: 0xFF33_6699)
        )
        let colorSnap = try XCTUnwrap(
            makeRowView(card: colorCard, metrics: metrics)
                .renderDragSnapshotImage(colorScheme: .light, displayScale: 1.0)
        )
        let colorPixel = try pixelRGBA(in: colorSnap, x: 20, y: 100)
        XCTAssertEqual(Int(colorPixel.r), 0x33, accuracy: 12)
        XCTAssertEqual(Int(colorPixel.g), 0x66, accuracy: 12)
        XCTAssertEqual(Int(colorPixel.b), 0x99, accuracy: 12)
    }

    // MARK: - Helpers

    private func makeCard(
        id: Int64,
        kind: PasteKind,
        preview: String,
        title: String? = nil,
        thumbnailPath: String? = nil,
        colorArgb: Int32? = nil,
        fileCount: UInt32? = nil,
        charCount: UInt32? = nil,
        urlTitle: String? = nil,
        urlRaw: String? = nil,
        primaryFileName: String? = nil,
        primaryFilePath: String? = nil,
        externalFolderName: String? = nil,
        richBackgroundArgb: Int32? = nil,
        richPreviewHtml: String? = nil,
        richPreviewRtf: String? = nil,
        sizeBytes: Int64 = 0
    ) -> PasteCardViewModel {
        PasteCardViewModel(
            id: id,
            createdAtMs: 1_700_000_000_000,
            kind: kind,
            preview: preview,
            title: title,
            sourceApp: nil,
            sourceIconPath: nil,
            thumbnailPath: thumbnailPath,
            colorArgb: colorArgb,
            fileCount: fileCount,
            charCount: charCount,
            urlTitle: urlTitle,
            urlRaw: urlRaw,
            primaryFileName: primaryFileName,
            primaryFilePath: primaryFilePath,
            externalFolderName: externalFolderName,
            isRefFiles: false,
            imageWidth: nil,
            imageHeight: nil,
            richBackgroundArgb: richBackgroundArgb,
            richPreviewHtml: richPreviewHtml,
            richPreviewRtf: richPreviewRtf,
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
        let offset = (y * width + x) * 4
        return (bytes[offset], bytes[offset + 1], bytes[offset + 2], bytes[offset + 3])
    }
}
