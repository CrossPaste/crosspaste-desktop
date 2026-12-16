import AppKit
import CrossPasteFFI
import Foundation
import SwiftUI

// MARK: - Color Accessibility (1:1 with Kotlin ColorAccessibility.kt + RichTextSidePreviewView.kt)

public enum CardColorAccessibility {
    public static let blackArgb: UInt32 = 0xFF00_0000
    public static let whiteArgb: UInt32 = 0xFFFF_FFFF
    public static let enhancedDarkTextArgb: UInt32 = 0xFF1A_1A1A
    public static let enhancedLightTextArgb: UInt32 = 0xFFF5_F5F5

    /// Relative luminance matching Jetpack Compose `Color.luminance()` (WCAG 2.0 sRGB linearization).
    public static func relativeLuminance(argb: UInt32) -> Double {
        CrossPasteFFI.colorRelativeLuminance(argb: argb)
    }

    /// Exact port of Kotlin `ColorAccessibility.isDarkColor(color)`: `luminance < 0.5`.
    public static func isDarkColor(argb: UInt32) -> Bool {
        CrossPasteFFI.colorIsDark(argb: argb)
    }

    /// WCAG 2.0 contrast ratio between two opaque ARGB colors.
    public static func contrastRatio(_ argb1: UInt32, _ argb2: UInt32) -> Double {
        CrossPasteFFI.colorContrastRatio(argb1: argb1, argb2: argb2)
    }

    /// Exact 1:1 port of Kotlin `ColorAccessibility.getBestTextColor()`.
    public static func bestTextColorArgb(forBackgroundArgb argb: UInt32) -> UInt32 {
        CrossPasteFFI.colorBestTextArgb(backgroundArgb: argb)
    }

    public static func bestTextColor(forBackgroundArgb argb: UInt32) -> Color {
        Color(argb: bestTextColorArgb(forBackgroundArgb: argb))
    }

    public static func bestTextColor(forBackgroundArgb argb: Int32) -> Color {
        bestTextColor(forBackgroundArgb: UInt32(bitPattern: argb))
    }

    public static func bestNSColor(forBackgroundArgb argb: Int32) -> NSColor {
        NSColor(argb: bestTextColorArgb(forBackgroundArgb: UInt32(bitPattern: argb)))
    }

    /// Composites translucent swatch colors over `backdropArgb` before computing
    /// WCAG contrast text color (matching Windows `CardColorAccessibility.ResolveColorCardTextArgb`).
    public static func resolveColorCardTextArgb(colorArgb: Int32, backdropArgb: UInt32) -> UInt32 {
        CrossPasteFFI.resolveColorCardTextArgb(colorArgb: colorArgb, backdropArgb: backdropArgb)
    }

    public static func resolveColorCardTextColor(colorArgb: Int32, backdropArgb: UInt32) -> Color {
        Color(argb: resolveColorCardTextArgb(colorArgb: colorArgb, backdropArgb: backdropArgb))
    }

    /// Text foreground and optional opaque pill backdrop for a hex label rendered over a
    /// checkerboard swatch preview.
    public struct CheckerboardTextStyle: Equatable, Sendable {
        public let textArgb: UInt32
        public let badgeBackgroundArgb: UInt32?

        public init(textArgb: UInt32, badgeBackgroundArgb: UInt32?) {
            self.textArgb = textArgb
            self.badgeBackgroundArgb = badgeBackgroundArgb
        }

        public var textColor: Color {
            Color(argb: textArgb)
        }

        public var badgeBackgroundColor: Color? {
            badgeBackgroundArgb.map { Color(argb: $0) }
        }
    }

    /// Evaluates WCAG contrast independently against both the composited light (`white @ 0.90`)
    /// and dark (`gray @ 0.28`) checkerboard tiles over `surfaceArgb`.
    public static func resolveCheckerboardTextStyle(
        colorArgb: Int32,
        surfaceArgb: UInt32
    ) -> CheckerboardTextStyle {
        let style = CrossPasteFFI.resolveCheckerboardTextStyle(
            colorArgb: colorArgb,
            surfaceArgb: surfaceArgb
        )
        return CheckerboardTextStyle(
            textArgb: style.textArgb,
            badgeBackgroundArgb: style.badgeBackgroundArgb
        )
    }

    /// Exact 1:1 port of Kotlin `RichTextSidePreviewView.kt` lines 52-66:
    /// composites translucent extracted background over `theme.palette.scheme.background` and picks
    /// `onBackground` when dark-mode polarity matches the active theme, or `background` when inverted.
    public static func resolveRichTextColors(
        richBackgroundArgb: Int32?,
        theme: CrossPasteTheme
    ) -> (backgroundArgb: UInt32, textArgb: UInt32) {
        let resolved = CrossPasteFFI.resolveRichTextColors(
            richBackgroundArgb: richBackgroundArgb,
            themeBackgroundArgb: theme.palette.scheme.background,
            themeOnBackgroundArgb: theme.palette.scheme.onBackground,
            themeIsDark: theme.isDark
        )
        return (resolved.backgroundArgb, resolved.textArgb)
    }
}

// MARK: - Shared Display & Preview Text Bounds (crosspaste-ui-core single source of truth)

public enum DisplayTextBounds {
    public static let limits: UiTextPreviewLimits = CrossPasteFFI.uiTextPreviewLimits()

    /// Bounds and sanitizes `text` locally in O(maxChars) without marshalling multi-megabyte
    /// strings across UniFFI, matching `crosspaste_ui_core::sanitize_bounded_display_text` 1:1.
    public static func sanitizeBounded(_ text: String, maxChars: Int) -> UiBoundedDisplayText {
        sanitizeBoundedScalars(text[...].unicodeScalars, originalText: text, maxChars: maxChars)
    }

    public static func boundedLabel(_ text: String) -> String {
        sanitizeBounded(text, maxChars: Int(limits.displayLabelMaxChars)).text
    }

    public static func boundedDetailUrl(_ url: String) -> UiBoundedDisplayText {
        sanitizeBounded(url, maxChars: Int(limits.detailUrlLabelMaxChars))
    }

    public static func boundedDetailText(_ text: String) -> UiBoundedDisplayText {
        sanitizeBounded(text, maxChars: Int(limits.detailTextPreviewMaxChars))
    }

    /// Pre-clamps an arbitrarily long URL locally in O(maxChars) while preserving head and tail
    /// segments, matching `crosspaste_ui_core::clamp_url_input_for_ellipsis` 1:1 without FFI copy.
    public static func clampUrlInputForEllipsis(
        _ url: String,
        maxChars: Int = Int(limits.urlEllipsisMaxInputChars)
    ) -> String {
        clampUrlScalarsForEllipsis(url[...].unicodeScalars, originalText: url, maxChars: maxChars)
    }

    /// Strips any leading `<scheme>://` and pre-clamps the remaining slice locally without
    /// marshalling oversized URLs/data-URIs across UniFFI.
    public static func stripUrlSchemeAndClampForEllipsis(
        _ url: String,
        maxChars: Int = Int(limits.urlEllipsisMaxInputChars)
    ) -> String {
        let strippedSlice: Substring
        if let range = url.range(of: "://", options: .literal) {
            strippedSlice = url[range.upperBound...]
        } else {
            strippedSlice = url[...]
        }
        return clampUrlScalarsForEllipsis(
            strippedSlice.unicodeScalars,
            originalText: nil,
            maxChars: maxChars
        )
    }

    private static func sanitizeBoundedScalars(
        _ scalars: Substring.UnicodeScalarView,
        originalText: String?,
        maxChars: Int
    ) -> UiBoundedDisplayText {
        guard !scalars.isEmpty else {
            return UiBoundedDisplayText(text: "", wasTruncated: false)
        }
        guard maxChars > 0 else {
            return UiBoundedDisplayText(text: "", wasTruncated: true)
        }

        var index = scalars.startIndex
        var count = 0
        var hasNul = false
        var cutoff: String.UnicodeScalarView.Index?
        while index < scalars.endIndex {
            if count == maxChars {
                cutoff = index
                break
            }
            if scalars[index] == "\0" {
                hasNul = true
            }
            index = scalars.index(after: index)
            count += 1
        }

        if let cutoff {
            let prefix = String(scalars[..<cutoff])
            let sanitized = hasNul
                ? prefix.replacingOccurrences(of: "\0", with: "\u{FFFD}", options: .literal)
                : prefix
            return UiBoundedDisplayText(text: sanitized + "…", wasTruncated: true)
        }
        let full = originalText ?? String(scalars)
        if hasNul {
            return UiBoundedDisplayText(
                text: full.replacingOccurrences(of: "\0", with: "\u{FFFD}", options: .literal),
                wasTruncated: false
            )
        }
        return UiBoundedDisplayText(text: full, wasTruncated: false)
    }

    private static func clampUrlScalarsForEllipsis(
        _ scalars: Substring.UnicodeScalarView,
        originalText: String?,
        maxChars: Int
    ) -> String {
        guard maxChars > 0, !scalars.isEmpty else {
            return ""
        }
        if maxChars <= 3 {
            return sanitizeBoundedScalars(scalars, originalText: originalText, maxChars: maxChars).text
        }

        var probe = scalars.startIndex
        var count = 0
        var exceedsLimit = false
        var hasNulInPrefix = false
        while probe < scalars.endIndex {
            if count == maxChars {
                exceedsLimit = true
                break
            }
            if scalars[probe] == "\0" {
                hasNulInPrefix = true
            }
            probe = scalars.index(after: probe)
            count += 1
        }

        if !exceedsLimit {
            let full = originalText ?? String(scalars)
            return hasNulInPrefix
                ? full.replacingOccurrences(of: "\0", with: "\u{FFFD}", options: .literal)
                : full
        }

        let available = maxChars - 1 // 1 scalar for '…'
        let rawHead = Int((Double(available) * 0.6).rounded())
        let headLen = min(max(rawHead, 1), max(1, available - 1))
        let tailLen = available - headLen

        var headEnd = scalars.startIndex
        for _ in 0 ..< headLen {
            headEnd = scalars.index(after: headEnd)
        }

        var tailStart = scalars.endIndex
        for _ in 0 ..< tailLen {
            tailStart = scalars.index(before: tailStart)
        }

        let headStr = String(scalars[..<headEnd])
        let tailStr = tailLen > 0 ? String(scalars[tailStart...]) : ""
        let combined = headStr + "…" + tailStr
        return combined.unicodeScalars.contains("\0")
            ? combined.replacingOccurrences(of: "\0", with: "\u{FFFD}", options: .literal)
            : combined
    }
}

// MARK: - URL Scheme Stripping & Middle Ellipsis (1:1 with Kotlin UrlUtils.kt)

public final class UrlMiddleEllipsisFormatter: @unchecked Sendable {
    public static let shared = UrlMiddleEllipsisFormatter()

    private let cache = NSCache<NSString, NSString>()

    public init(countLimit: Int = 128) {
        cache.countLimit = countLimit
    }

    public func trim() {
        cache.removeAllObjects()
    }

    /// Exact port of Kotlin `UrlUtils.removeUrlScheme(url)`.
    public static func removeUrlScheme(_ url: String) -> String {
        CrossPasteFFI.removeUrlScheme(url: url)
    }

    /// Exact 1:1 port of Kotlin `UrlUtils.createMiddleEllipsisText`:
    /// strips the URL scheme (`://`), preserves earlier lines intact when `maxLines > 1`, and
    /// applies a binary-searched middle ellipsis (`…`) at `ellipsisPosition` (default `0.6`) on
    /// the last visible line so both host and trailing path remain readable.
    public func format(
        url: String,
        maxLines: Int,
        availableWidth: CGFloat,
        font: NSFont,
        ellipsisPosition: CGFloat = 0.6
    ) -> String {
        let clampedLines = max(1, maxLines)
        let text = DisplayTextBounds.stripUrlSchemeAndClampForEllipsis(url)
        guard !text.isEmpty, availableWidth > 1 else {
            return text
        }

        let widthBucket = Int((availableWidth * 2).rounded())
        let posBucket = Int((ellipsisPosition * 100).rounded())
        let key = "\(text)#\(clampedLines)#\(widthBucket)#\(font.fontName)#\(Int((font.pointSize * 10).rounded()))#\(posBucket)" as NSString
        if let cached = cache.object(forKey: key) {
            return cached as String
        }

        let result = Self.computeMiddleEllipsis(
            text: text,
            maxLines: clampedLines,
            availableWidth: availableWidth,
            font: font,
            ellipsisPosition: ellipsisPosition
        )
        cache.setObject(result as NSString, forKey: key)
        return result
    }

    private struct LayoutMetrics {
        let lineCount: Int
        let hasVisualOverflow: Bool
        let lineEndOffsets: [Int] // UTF-16 end offsets per line
    }

    private final class ReusableTextMeasurer {
        private let attributes: [NSAttributedString.Key: Any]
        private let storage: NSTextStorage
        private let container: NSTextContainer
        private let layoutManager: NSLayoutManager

        init(availableWidth: CGFloat, font: NSFont) {
            let paragraphStyle = NSMutableParagraphStyle()
            paragraphStyle.lineBreakMode = .byWordWrapping
            self.attributes = [
                .font: font,
                .paragraphStyle: paragraphStyle,
            ]
            self.storage = NSTextStorage()
            self.container = NSTextContainer(size: NSSize(width: availableWidth, height: CGFloat.greatestFiniteMagnitude))
            self.container.lineFragmentPadding = 0
            self.container.lineBreakMode = .byWordWrapping
            self.layoutManager = NSLayoutManager()
            self.layoutManager.addTextContainer(self.container)
            self.storage.addLayoutManager(self.layoutManager)
        }

        func measure(_ text: String, maxLines: Int) -> LayoutMetrics {
            container.maximumNumberOfLines = maxLines
            storage.setAttributedString(NSAttributedString(string: text, attributes: attributes))
            layoutManager.ensureLayout(for: container)

            let totalGlyphs = layoutManager.numberOfGlyphs
            var lineEnds: [Int] = []
            var glyphIndex = 0
            var lastDisplayedGlyphEnd = 0
            while glyphIndex < totalGlyphs {
                var lineRange = NSRange(location: 0, length: 0)
                let rect = layoutManager.lineFragmentRect(forGlyphAt: glyphIndex, effectiveRange: &lineRange)
                if lineRange.length == 0 {
                    break
                }
                if rect.width <= 0 && rect.height <= 0 {
                    break
                }
                let charRange = layoutManager.characterRange(forGlyphRange: lineRange, actualGlyphRange: nil)
                lineEnds.append(charRange.location + charRange.length)
                lastDisplayedGlyphEnd = lineRange.location + lineRange.length
                glyphIndex = lastDisplayedGlyphEnd
                if lineEnds.count >= maxLines {
                    break
                }
            }

            let visibleCharEnd = lineEnds.last ?? 0
            let totalUTF16 = (text as NSString).length
            let hasOverflow = lastDisplayedGlyphEnd < totalGlyphs || visibleCharEnd < totalUTF16
            return LayoutMetrics(
                lineCount: lineEnds.count,
                hasVisualOverflow: hasOverflow,
                lineEndOffsets: lineEnds
            )
        }
    }

    private static func computeMiddleEllipsis(
        text: String,
        maxLines: Int,
        availableWidth: CGFloat,
        font: NSFont,
        ellipsisPosition: CGFloat
    ) -> String {
        let hasLineBreak = text.contains("\n") || text.contains("\r")
        let fontAttrs: [NSAttributedString.Key: Any] = [.font: font]
        if !hasLineBreak {
            let singleLineWidth = (text as NSString).size(withAttributes: fontAttrs).width
            if singleLineWidth <= availableWidth {
                return text
            }
            if maxLines == 1 {
                let chars = Array(text)
                guard chars.count > 2 else { return text }
                return singleLineEllipsisFast(
                    chars: chars,
                    availableWidth: availableWidth,
                    fontAttributes: fontAttrs,
                    ellipsisPosition: ellipsisPosition
                )
            }
        }

        let measurer = ReusableTextMeasurer(availableWidth: availableWidth, font: font)
        let full = measurer.measure(text, maxLines: maxLines)
        if !full.hasVisualOverflow {
            return text
        }

        let chars = Array(text)
        guard chars.count > 2 else { return text }

        if maxLines == 1 {
            return singleLineEllipsis(
                chars: chars,
                measurer: measurer,
                ellipsisPosition: ellipsisPosition
            )
        }

        return multiLineEllipsis(
            text: text,
            chars: chars,
            maxLines: maxLines,
            measurer: measurer,
            ellipsisPosition: ellipsisPosition
        )
    }

    private static func singleLineEllipsisFast(
        chars: [Character],
        availableWidth: CGFloat,
        fontAttributes: [NSAttributedString.Key: Any],
        ellipsisPosition: CGFloat
    ) -> String {
        let ellipsis = "…"
        var left = 1
        var right = chars.count
        var bestFit = ellipsis

        while left <= right {
            let totalLength = (left + right) / 2
            let availableForText = totalLength - 1
            if availableForText <= 0 {
                left = totalLength + 1
                continue
            }

            let prefixLength = max(1, Int(CGFloat(availableForText) * ellipsisPosition))
            let suffixLength = max(0, availableForText - prefixLength)

            var candidate = String(chars.prefix(prefixLength))
            candidate.append(ellipsis)
            if suffixLength > 0 && prefixLength + suffixLength <= chars.count {
                candidate.append(contentsOf: chars.suffix(suffixLength))
            }

            if (candidate as NSString).size(withAttributes: fontAttributes).width <= availableWidth {
                bestFit = candidate
                left = totalLength + 1
            } else {
                right = totalLength - 1
            }
        }

        return bestFit
    }

    private static func singleLineEllipsis(
        chars: [Character],
        measurer: ReusableTextMeasurer,
        ellipsisPosition: CGFloat
    ) -> String {
        let ellipsis = "…"
        var left = 1
        var right = chars.count
        var bestFit = ellipsis

        while left <= right {
            let totalLength = (left + right) / 2
            let availableForText = totalLength - 1
            if availableForText <= 0 {
                left = totalLength + 1
                continue
            }

            let prefixLength = max(1, Int(CGFloat(availableForText) * ellipsisPosition))
            let suffixLength = max(0, availableForText - prefixLength)

            var candidate = String(chars.prefix(prefixLength))
            candidate.append(ellipsis)
            if suffixLength > 0 && prefixLength + suffixLength <= chars.count {
                candidate.append(contentsOf: chars.suffix(suffixLength))
            }

            let metrics = measurer.measure(candidate, maxLines: 1)
            if !metrics.hasVisualOverflow && metrics.lineCount <= 1 {
                bestFit = candidate
                left = totalLength + 1
            } else {
                right = totalLength - 1
            }
        }

        return bestFit
    }

    private static func multiLineEllipsis(
        text: String,
        chars: [Character],
        maxLines: Int,
        measurer: ReusableTextMeasurer,
        ellipsisPosition: CGFloat
    ) -> String {
        let ellipsis = "…"
        let prior = measurer.measure(text, maxLines: maxLines - 1)
        guard let splitUTF16 = prior.lineEndOffsets.last, splitUTF16 > 0 else {
            return singleLineEllipsis(
                chars: chars,
                measurer: measurer,
                ellipsisPosition: ellipsisPosition
            )
        }

        let nsText = text as NSString
        let safeSplit = min(splitUTF16, nsText.length)
        let preservedText = nsText.substring(to: safeSplit)
        let remainingText = nsText.substring(from: safeSplit).trimmingCharacters(in: .whitespacesAndNewlines)
        guard !remainingText.isEmpty else {
            return text
        }

        let remainingChars = Array(remainingText)
        var left = 1
        var right = remainingChars.count + 1
        var bestFit = preservedText + ellipsis

        while left <= right {
            let totalLastLineLength = (left + right) / 2
            let availableForText = totalLastLineLength - 1
            if availableForText <= 0 {
                left = totalLastLineLength + 1
                continue
            }

            let lastLinePrefixLength = max(1, Int(CGFloat(availableForText) * ellipsisPosition))
            let lastLineSuffixLength = max(0, availableForText - lastLinePrefixLength)

            var candidate = preservedText
            candidate.append(contentsOf: remainingChars.prefix(lastLinePrefixLength))
            candidate.append(ellipsis)
            if lastLineSuffixLength > 0 {
                candidate.append(contentsOf: chars.suffix(min(lastLineSuffixLength, chars.count)))
            }

            let metrics = measurer.measure(candidate, maxLines: maxLines)
            if !metrics.hasVisualOverflow && metrics.lineCount <= maxLines {
                bestFit = candidate
                left = totalLastLineLength + 1
            } else {
                right = totalLastLineLength - 1
            }
        }

        return bestFit
    }
}

// MARK: - Off-Main File Metadata Cache & FileBottomSolid Resolver (1:1 with FileBottomSolid.kt)

public struct FileCardMetadata: Equatable, Sendable {
    public let isDirectory: Bool
    public let fileSizeBytes: Int64?

    public init(isDirectory: Bool, fileSizeBytes: Int64?) {
        self.isDirectory = isDirectory
        self.fileSizeBytes = fileSizeBytes
    }
}

private final class CachedFileCardMetadataBox: NSObject {
    let metadata: FileCardMetadata

    init(_ metadata: FileCardMetadata) {
        self.metadata = metadata
    }
}

/// Off-main-thread `FileManager` stat cache for File paste cards so directory detection and exact
/// file size reads never block the UI thread during horizontal scrolling.
public final class FileCardMetadataCache: @unchecked Sendable {
    public static let shared = FileCardMetadataCache()

    private final class InFlightFileMetadataRequest {
        let operation: BlockOperation
        var hasStarted = false
        var waiters: [UUID: @MainActor (FileCardMetadata?) -> Void]

        init(operation: BlockOperation, waiters: [UUID: @MainActor (FileCardMetadata?) -> Void]) {
            self.operation = operation
            self.waiters = waiters
        }
    }

    private let cache = NSCache<NSString, CachedFileCardMetadataBox>()
    private let lock = NSLock()
    private var inFlight: [String: InFlightFileMetadataRequest] = [:]
    private let queue: OperationQueue = {
        let q = OperationQueue()
        q.name = "com.crosspaste.macos.file-card-metadata"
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

    public static func cacheKey(cardId: Int64, path: String) -> String {
        "\(cardId)#\(path)"
    }

    public func cachedMetadata(forCardId cardId: Int64, path: String) -> FileCardMetadata? {
        cache.object(forKey: Self.cacheKey(cardId: cardId, path: path) as NSString)?.metadata
    }

    @discardableResult
    public func loadMetadata(
        forCardId cardId: Int64,
        path: String,
        completion: @escaping @MainActor (FileCardMetadata?) -> Void
    ) -> ImageLoadToken? {
        let key = Self.cacheKey(cardId: cardId, path: path)
        if let cached = cache.object(forKey: key as NSString)?.metadata {
            Task { @MainActor in
                completion(cached)
            }
            return nil
        }

        let waiterId = UUID()
        lock.lock()
        if let existing = inFlight[key] {
            existing.waiters[waiterId] = completion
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

            let metadata = autoreleasepool { Self.readMetadata(atPath: path) }
            if let metadata {
                self.cache.setObject(CachedFileCardMetadataBox(metadata), forKey: key as NSString)
            }

            self.lock.lock()
            let callbacks: [@MainActor (FileCardMetadata?) -> Void]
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
                    callback(metadata)
                }
            }
        }
        inFlight[key] = InFlightFileMetadataRequest(operation: operation, waiters: [waiterId: completion])
        lock.unlock()

        queue.addOperation(operation)
        return ImageLoadToken { [weak self] in
            self?.cancelWaiter(key: key, waiterId: waiterId)
        }
    }

    private func cancelWaiter(key: String, waiterId: UUID) {
        lock.lock()
        guard let request = inFlight[key] else {
            lock.unlock()
            return
        }
        request.waiters.removeValue(forKey: waiterId)
        let toCancel: BlockOperation?
        if request.waiters.isEmpty && !request.hasStarted {
            inFlight.removeValue(forKey: key)
            toCancel = request.operation
        } else {
            toCancel = nil
        }
        lock.unlock()
        toCancel?.cancel()
    }

    public static func readMetadata(atPath path: String) -> FileCardMetadata? {
        var isDir: ObjCBool = false
        guard FileManager.default.fileExists(atPath: path, isDirectory: &isDir) else {
            return nil
        }
        if isDir.boolValue {
            return FileCardMetadata(isDirectory: true, fileSizeBytes: nil)
        }
        let attrs = try? FileManager.default.attributesOfItem(atPath: path)
        let size = (attrs?[.size] as? NSNumber)?.int64Value
        return FileCardMetadata(isDirectory: false, fileSizeBytes: size)
    }
}

/// 1:1 port of Kotlin `FileDisplayInfo` + `getFileDisplayInfo` + `FilesPreviewBottomBar`
/// (`FileBottomSolid.kt`, `FilesSidePreviewView.kt`).
public struct FileCardDisplayInfo: Equatable, Sendable {
    public let title: String?
    public let subtitle: String

    public init(title: String?, subtitle: String) {
        self.title = title
        self.subtitle = subtitle
    }

    public static func resolve(
        fileCount: Int,
        primaryFileName: String?,
        primaryFilePath: String?,
        preview: String,
        externalFolderName: String?,
        fallbackSizeBytes: Int64,
        metadata: FileCardMetadata?,
        folderLabel: String,
        inFolderFormatter: (String) -> String
    ) -> FileCardDisplayInfo {
        let inFolderLabel = externalFolderName.flatMap { $0.isEmpty ? nil : inFolderFormatter($0) }
        let resolved = CrossPasteFFI.resolveFileCardDisplayInfo(
            fileCount: UInt32(max(0, fileCount)),
            primaryFileName: primaryFileName,
            primaryFilePath: primaryFilePath,
            preview: preview,
            inFolderLabel: inFolderLabel,
            fallbackSizeBytes: fallbackSizeBytes,
            isDirectory: metadata?.isDirectory,
            metadataFileSizeBytes: metadata?.fileSizeBytes,
            folderLabel: folderLabel
        )
        return FileCardDisplayInfo(
            title: resolved.title,
            subtitle: resolved.subtitle
        )
    }
}

// MARK: - BottomGradientView (1:1 with Kotlin BottomGradient.kt)

public struct BottomGradientView: View {
    public static let defaultTextArgb: UInt32 = 0x8A8A_8A8A

    public let text: String
    public let backgroundArgb: UInt32

    @Environment(\.crossPasteTheme) private var theme

    public init(text: String, backgroundArgb: UInt32) {
        self.text = text
        self.backgroundArgb = backgroundArgb
    }

    public static func resolvedTextColor(forBackgroundArgb backgroundArgb: UInt32) -> Color {
        Color(argb: CrossPasteFFI.resolveBottomGradientTextArgb(backgroundArgb: backgroundArgb))
    }

    public var body: some View {
        let bg = Color(argb: backgroundArgb)
        ZStack {
            LinearGradient(
                colors: [
                    bg.opacity(0.2),
                    bg.opacity(0.8),
                    bg.opacity(0.9),
                    bg,
                    bg,
                    bg,
                ],
                startPoint: .top,
                endPoint: .bottom
            )

            Text(text)
                .font(theme.font(size: 12, weight: .medium))
                .foregroundStyle(Self.resolvedTextColor(forBackgroundArgb: backgroundArgb))
                .lineLimit(1)
                .truncationMode(.tail)
                .padding(.horizontal, CrossPasteUISize.medium)
        }
        .frame(maxWidth: .infinity)
        .frame(height: CrossPasteUISize.xxxLarge)
    }
}

// MARK: - URL & File Bottom Solid Bars (1:1 with UrlBottomSolid.kt & FileBottomSolid.kt)

public struct UrlBottomSolidView: View {
    public let title: String?
    public let url: String
    public let cardWidth: CGFloat
    public let maxLines: Int

    @Environment(\.crossPasteTheme) private var theme

    public init(title: String?, url: String, cardWidth: CGFloat, maxLines: Int = 2) {
        self.title = title
        self.url = url
        self.cardWidth = cardWidth
        self.maxLines = maxLines
    }

    public var body: some View {
        let hasTitle = title.map { !$0.isEmpty } ?? false
        let displayMaxLines = max(1, hasTitle ? maxLines - 1 : maxLines)
        let availableWidth = max(1, cardWidth - CrossPasteUISize.tiny * 2)
        let urlNSFont = CrossPasteFontResolver.nsFont(familyName: theme.fontFamily, size: 12, weight: .regular)
        let formattedUrl = UrlMiddleEllipsisFormatter.shared.format(
            url: url,
            maxLines: displayMaxLines,
            availableWidth: availableWidth,
            font: urlNSFont,
            ellipsisPosition: 0.6
        )

        VStack(alignment: .leading, spacing: CrossPasteUISize.tiny4X) {
            if let title, !title.isEmpty {
                Text(DisplayTextBounds.boundedLabel(title))
                    .font(theme.font(size: 14, weight: .bold))
                    .foregroundStyle(theme.onSurface)
                    .lineLimit(1)
                    .truncationMode(.tail)
            }

            Text(formattedUrl)
                .font(theme.font(size: 12, weight: .regular))
                .foregroundStyle(theme.onSurface.opacity(0.65))
                .lineLimit(displayMaxLines)
                .truncationMode(.tail)
                .multilineTextAlignment(.leading)
        }
        .padding(.horizontal, CrossPasteUISize.tiny)
        .frame(width: cardWidth, height: CrossPasteUISize.huge, alignment: .leading)
        .background(theme.topBackground)
    }
}

public struct FileBottomSolidView: View {
    public let displayInfo: FileCardDisplayInfo
    public let cardWidth: CGFloat

    @Environment(\.crossPasteTheme) private var theme

    public init(displayInfo: FileCardDisplayInfo, cardWidth: CGFloat) {
        self.displayInfo = displayInfo
        self.cardWidth = cardWidth
    }

    public var body: some View {
        let hasTitle = displayInfo.title.map { !$0.isEmpty } ?? false
        let subtitleMaxLines = hasTitle ? 1 : 2

        VStack(alignment: .leading, spacing: CrossPasteUISize.tiny4X) {
            if let title = displayInfo.title, !title.isEmpty {
                Text(DisplayTextBounds.boundedLabel(title))
                    .font(theme.font(size: 14, weight: .bold))
                    .foregroundStyle(theme.onSurface)
                    .lineLimit(1)
                    .truncationMode(.tail)
            }

            if !displayInfo.subtitle.isEmpty {
                Text(DisplayTextBounds.boundedLabel(displayInfo.subtitle))
                    .font(theme.font(size: 12, weight: .regular))
                    .foregroundStyle(theme.onSurface.opacity(0.65))
                    .lineLimit(subtitleMaxLines)
                    .truncationMode(.tail)
                    .multilineTextAlignment(.leading)
            }
        }
        .padding(CrossPasteUISize.tiny)
        .frame(width: cardWidth, height: CrossPasteUISize.huge, alignment: .leading)
        .background(theme.topBackground)
    }
}

// MARK: - URL Fallback Icon & Smart OpenGraph Preview (1:1 with PasteUrlIcon.kt + UrlSidePreviewView.kt)

/// 1:1 port of Kotlin `PasteUrlIcon(size = xxxxLarge)` fallback (`urlTypeIconData.IconContent()`):
/// `36 × 36` rounded-`10` container (`url` pastel bg + `18 pt` `.link` glyph) centered in `48 × 48`.
public struct UrlPreviewFallbackIconView: View {
    @Environment(\.crossPasteTheme) private var theme

    public init() {}

    public var body: some View {
        let urlColors = theme.palette.pasteTypeIcons.url
        let iconSize = CrossPasteUISize.large // 18 pt
        let badgeSize = iconSize * 2 // 36 pt
        ZStack {
            RoundedRectangle(cornerRadius: CrossPasteUISize.small3X, style: .continuous)
                .fill(Color(argb: urlColors.bgColor))
                .frame(width: badgeSize, height: badgeSize)
            CrossPasteIconView(.link, size: iconSize)
                .foregroundStyle(Color(argb: urlColors.color))
        }
        .frame(width: CrossPasteUISize.xxxxLarge, height: CrossPasteUISize.xxxxLarge)
    }
}

/// 1:1 port of Kotlin `UrlSidePreviewView.kt` OpenGraph preview box using `SmartImageDisplayStrategy`.
public struct SmartUrlPreviewView: View {
    public let openGraphPath: String?
    public let containerSize: CGSize
    public let displayScale: CGFloat
    public let strategy: SmartImageDisplayStrategy
    public let forDragSnapshot: Bool
    public let preloadedSnapshotImage: NSImage?
    public let onImageResolved: ((NSImage) -> Void)?

    /// Cache-backed refresh token paired with a non-observable `VisibleImageBox` so visible cards
    /// survive shared-cache eviction without re-decoding and off-screen cards release bitmaps in
    /// `.onDisappear` with zero SwiftUI `@State` mutations.
    @State private var loadRevision: UInt64 = 0
    @State private var visibleImageBox = VisibleImageBox()

    public init(
        openGraphPath: String?,
        containerSize: CGSize,
        displayScale: CGFloat,
        strategy: SmartImageDisplayStrategy = .default,
        forDragSnapshot: Bool = false,
        preloadedSnapshotImage: NSImage? = nil,
        onImageResolved: ((NSImage) -> Void)? = nil
    ) {
        self.openGraphPath = openGraphPath
        self.containerSize = containerSize
        self.displayScale = displayScale
        self.strategy = strategy
        self.forDragSnapshot = forDragSnapshot
        self.preloadedSnapshotImage = preloadedSnapshotImage
        self.onImageResolved = onImageResolved
    }

    private var decodeMaxPixelSize: Int {
        let scale = max(displayScale, 1.0)
        let targetPx = CGSize(width: containerSize.width * scale, height: containerSize.height * scale)
        // OpenGraph thumbnails match the wide ~1.9:1 preview container; decode at exact 1.0×
        // Retina container pixels instead of 1.5× (which allocates 2.25× pixels + CA texture).
        return strategy.computeDecodeMaxPixelSize(
            srcSize: nil,
            targetSizePx: targetPx,
            unknownSourceScale: 1.0,
            unknownSourceMinPx: 256.0
        )
    }

    @ViewBuilder
    private func renderSmartImage(_ image: NSImage) -> some View {
        SmartScaledImageView(
            image: image,
            sourcePixelSize: nil,
            containerSize: containerSize,
            strategy: strategy
        )
        .frame(width: containerSize.width, height: containerSize.height)
        .clipped()
    }

    public var body: some View {
        let _ = loadRevision
        ZStack {
            if let path = openGraphPath {
                let maxPx = decodeMaxPixelSize
                let taskKey = "\(path)#\(maxPx)"
                if forDragSnapshot {
                    if let resolved = preloadedSnapshotImage ?? ImageCache.shared.cachedImage(forPath: path, maxPixelSize: maxPx) {
                        renderSmartImage(resolved)
                    } else {
                        UrlPreviewFallbackIconView()
                    }
                } else if let resolved = ImageCache.shared.cachedImage(forPath: path, maxPixelSize: maxPx)
                    ?? visibleImageBox.image(forKey: taskKey)
                {
                    let _ = {
                        if visibleImageBox.isVisible {
                            visibleImageBox.storeIfVisible(resolved, forKey: taskKey)
                            onImageResolved?(resolved)
                        }
                    }()
                    renderSmartImage(resolved)
                } else {
                    let _ = visibleImageBox.clearImage()
                    UrlPreviewFallbackIconView()
                        .task(id: taskKey) {
                            guard !visibleImageBox.isDisappeared else { return }
                            if let cached = ImageCache.shared.cachedImage(forPath: path, maxPixelSize: maxPx) {
                                visibleImageBox.storeIfVisible(cached, forKey: taskKey)
                                if visibleImageBox.isVisible {
                                    onImageResolved?(cached)
                                }
                                loadRevision &+= 1
                                return
                            }
                            let expectedPath = path
                            let expectedPx = maxPx
                            let image = await ImageCache.shared.loadImage(
                                path: expectedPath,
                                maxPixelSize: expectedPx
                            )
                            guard !Task.isCancelled,
                                  !visibleImageBox.isDisappeared,
                                  openGraphPath == expectedPath,
                                  decodeMaxPixelSize == expectedPx
                            else {
                                return
                            }
                            if let image {
                                visibleImageBox.storeIfVisible(image, forKey: taskKey)
                                if visibleImageBox.isVisible {
                                    onImageResolved?(image)
                                }
                                loadRevision &+= 1
                            }
                        }
                }
            } else {
                let _ = visibleImageBox.clearImage()
                UrlPreviewFallbackIconView()
            }
        }
        .frame(width: containerSize.width, height: containerSize.height)
        .clipped()
        .onAppear {
            if !forDragSnapshot, let path = openGraphPath {
                let maxPx = decodeMaxPixelSize
                let taskKey = "\(path)#\(maxPx)"
                let cached = ImageCache.shared.cachedImage(forPath: path, maxPixelSize: maxPx)
                visibleImageBox.markVisible(image: cached, forKey: taskKey)
                if let cached {
                    onImageResolved?(cached)
                }
            } else {
                visibleImageBox.markVisible(image: nil, forKey: nil)
            }
        }
        .onDisappear {
            visibleImageBox.markDisappeared()
        }
    }
}

// MARK: - Video File Preview (1:1 with Kotlin VideoFilePreviewContent.kt)

/// 1:1 port of Kotlin `VideoFilePreviewContent.kt`:
/// - Renders the video thumbnail using `SmartImageDisplayStrategy` when available
/// - Falls back to `NativeMultiFileIconView` (`96 pt`, `AppUISize.massive`) while loading/missing
/// - Always centers a `60 pt` (`huge`) circular `black @ 0.5` play badge with a `48 pt` (`xxxxLarge`)
///   white `Play_arrow` glyph over both the thumbnail and the fallback icon.
public struct VideoFilePreviewView: View {
    public let videoPath: String
    public let thumbnail: NSImage?
    public let containerSize: CGSize
    public let strategy: SmartImageDisplayStrategy

    public init(
        videoPath: String,
        thumbnail: NSImage?,
        containerSize: CGSize,
        strategy: SmartImageDisplayStrategy = .default
    ) {
        self.videoPath = videoPath
        self.thumbnail = thumbnail
        self.containerSize = containerSize
        self.strategy = strategy
    }

    public var body: some View {
        ZStack {
            if let thumbnail {
                SmartScaledImageView(
                    image: thumbnail,
                    sourcePixelSize: nil,
                    containerSize: containerSize,
                    strategy: strategy
                )
            } else {
                NativeMultiFileIconView(
                    filePaths: [videoPath],
                    fileCount: 1,
                    size: CrossPasteUISize.massive
                )
            }

            ZStack {
                Circle()
                    .fill(Color.black.opacity(0.5))
                    .frame(width: CrossPasteUISize.huge, height: CrossPasteUISize.huge)
                CrossPasteIconView(.playArrow, size: CrossPasteUISize.xxxxLarge)
                    .foregroundStyle(Color.white)
            }
        }
        .frame(width: containerSize.width, height: containerSize.height)
        .clipped()
    }
}
