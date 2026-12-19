import AppKit
import CrossPasteFFI
import Foundation
import SwiftUI

// MARK: - Rich Text (HTML / RTF) Preview Cache (WebKit-Free)

// MARK: - Bounded RTF Preview Truncator (off-main-thread, prevents MainActor stalls on large RTF)

public enum RtfPreviewTruncator {
    public static let maxPreviewLines = Int(DisplayTextBounds.limits.cardRichTextMaxLines)
    public static let maxPreviewChars = Int(DisplayTextBounds.limits.cardRichTextMaxChars)
    public static let maxHeaderBytes = 64 * 1024
    public static let maxOutputBytes = 48 * 1024
    public static let maxInputBytes = 2 * 1024 * 1024

    /// Returns whether an RTF payload explicitly declares a font table (`\fonttbl`).
    public static func hasExplicitFontTable(_ rtf: String) -> Bool {
        CrossPasteFFI.rtfHasExplicitFontTable(rtf: rtf)
    }

    /// Injects a document-default `\fs<halfPoints>` right after the RTF header prefix (and after
    /// `\plain` resets in the body) so runs without an explicit `\fs` inherit `fontSize`.
    public static func injectDefaultFontSize(_ rtf: String, fontSize: CGFloat) -> String {
        CrossPasteFFI.injectRtfDefaultFontSize(rtf: rtf, fontSize: Double(fontSize))
    }

    /// Produces a compact, syntactically balanced RTF document bounded to `maxLines` / `maxChars`
    /// while preserving header font/color tables separately from the body budget (`maxBytes`).
    public static func truncateForPreview(
        _ rtf: String,
        maxLines: Int = maxPreviewLines,
        maxChars: Int = maxPreviewChars,
        maxBytes: Int = maxOutputBytes
    ) -> String? {
        CrossPasteFFI.truncateRtfForPreview(
            rtf: rtf,
            maxLines: UInt32(max(0, maxLines)),
            maxChars: UInt32(max(0, maxChars)),
            maxBytes: UInt32(max(0, maxBytes))
        )
    }

    /// Clamps an `NSAttributedString` to at most `maxLines` lines and `maxUTF16Length` UTF-16 code
    /// units along composed character boundaries so downstream attribute enumeration and Swift
    /// `AttributedString` conversion stay sub-millisecond.
    public static func clampAttributedStringForPreview(
        _ attributed: NSAttributedString,
        maxLines: Int = maxPreviewLines,
        maxUTF16Length: Int = maxPreviewChars
    ) -> NSAttributedString {
        let nsString = attributed.string as NSString
        let totalLength = nsString.length
        guard totalLength > 0 else { return attributed }

        var cutoff = min(totalLength, maxUTF16Length)
        var linesSeen = 0
        var scan = 0
        while scan < cutoff {
            let nl = nsString.range(of: "\n", options: [], range: NSRange(location: scan, length: cutoff - scan))
            if nl.location == NSNotFound {
                break
            }
            linesSeen += 1
            if linesSeen >= maxLines {
                cutoff = nl.location
                break
            }
            scan = nl.location + nl.length
        }

        if cutoff >= totalLength {
            return attributed
        }
        if cutoff > 0 {
            let composed = nsString.rangeOfComposedCharacterSequence(at: cutoff - 1)
            if composed.location + composed.length > cutoff {
                cutoff = composed.location
            }
        }
        return attributed.attributedSubstring(from: NSRange(location: 0, length: cutoff))
    }
}

private final class CachedSwiftUIAttributedStringBox: NSObject {
    let attributed: AttributedString

    init(_ attributed: AttributedString) {
        self.attributed = attributed
    }
}

/// WebKit-free cache for HTML and RTF card previews.
///
/// HTML is parsed off the main thread by Rust's `parseHtmlToRichText` (`html5ever` →
/// `RichTextDocument`) and converted to `NSAttributedString` on `@MainActor` via
/// `RichTextAttributedAdapter` — never calling AppKit's WebKit-backed
/// `NSAttributedString(data:options:[.documentType: .html])`.
/// RTF is truncated to a bounded preview off the main thread via `RtfPreviewTruncator` before
/// AppKit's native RTF reader runs on `@MainActor`.
public final class RichTextPreviewCache: @unchecked Sendable {
    public static let shared = RichTextPreviewCache()

    /// Preview bounds for card rendering (shared with Windows/Linux via `crosspaste-ui-core`:
    /// cards render with `.lineLimit(9)`, so clamping parsed HTML/RTF documents to 12 paragraphs /
    /// 600 characters off the main thread preserves visual fidelity while slashing allocations).
    public static let maxHtmlPreviewParagraphs = Int(DisplayTextBounds.limits.cardRichTextMaxLines)
    public static let maxHtmlPreviewChars = Int(DisplayTextBounds.limits.cardRichTextMaxChars)

    private let lock = NSLock()
    private var trimGeneration: UInt64 = 0
    private let attributedCache = NSCache<NSString, NSAttributedString>()
    private let swiftUIAttributedCache = NSCache<NSString, CachedSwiftUIAttributedStringBox>()
    private let queue: OperationQueue = {
        let q = OperationQueue()
        q.name = "com.crosspaste.macos.richtext-preview"
        q.qualityOfService = .userInitiated
        q.maxConcurrentOperationCount = 2
        return q
    }()

    public init() {
        attributedCache.countLimit = 32
        attributedCache.totalCostLimit = 2 * 1024 * 1024
        swiftUIAttributedCache.countLimit = 64
        swiftUIAttributedCache.totalCostLimit = 4 * 1024 * 1024
    }

    private func currentTrimGeneration() -> UInt64 {
        lock.lock()
        defer { lock.unlock() }
        return trimGeneration
    }

    public func trim() {
        lock.lock()
        trimGeneration &+= 1
        lock.unlock()
        attributedCache.removeAllObjects()
        swiftUIAttributedCache.removeAllObjects()
    }

    /// Clamps a normalized `RichTextDocument` to card preview bounds via `crosspaste-ui-core`.
    public static func clampDocumentForPreview(
        _ document: RichTextDocument,
        maxParagraphs: Int = maxHtmlPreviewParagraphs,
        maxChars: Int = maxHtmlPreviewChars
    ) -> RichTextDocument {
        CrossPasteFFI.truncateRichTextForPreview(
            document: document,
            maxLines: UInt32(max(0, maxParagraphs)),
            maxChars: UInt32(max(0, maxChars))
        )
    }

    public func cached(key: String) -> NSAttributedString? {
        attributedCache.object(forKey: key as NSString)
    }

    /// Returns a pre-converted SwiftUI `AttributedString` for synchronous card rendering during
    /// scrolling, avoiding repeated `NSAttributedString` -> `AttributedString` conversions.
    public func cachedAttributedString(key: String) -> AttributedString? {
        let nsKey = key as NSString
        if let boxed = swiftUIAttributedCache.object(forKey: nsKey) {
            return boxed.attributed
        }
        if let nsAttr = attributedCache.object(forKey: nsKey),
           let converted = try? AttributedString(nsAttr, including: \.appKit)
        {
            swiftUIAttributedCache.setObject(
                CachedSwiftUIAttributedStringBox(converted),
                forKey: nsKey,
                cost: max(nsAttr.length * 16, 1)
            )
            return converted
        }
        return nil
    }

    private func storeRendered(
        _ rendered: NSAttributedString,
        forKey cacheKey: String,
        expectedGeneration: UInt64
    ) {
        guard currentTrimGeneration() == expectedGeneration else { return }
        let nsKey = cacheKey as NSString
        let estimatedCost = max(rendered.length * 16, 1)
        attributedCache.setObject(rendered, forKey: nsKey, cost: estimatedCost)
        if let converted = try? AttributedString(rendered, including: \.appKit) {
            swiftUIAttributedCache.setObject(
                CachedSwiftUIAttributedStringBox(converted),
                forKey: nsKey,
                cost: estimatedCost
            )
        }
    }

    @discardableResult
    public func loadAttributedString(
        cacheKey: String,
        html: String?,
        rtf: String?,
        fontSize: CGFloat = 14,
        fontFamily: String? = nil,
        defaultTextColorArgb: Int32? = nil,
        completion: @escaping @MainActor (NSAttributedString?) -> Void
    ) -> ImageLoadToken? {
        if let existing = attributedCache.object(forKey: cacheKey as NSString) {
            Task { @MainActor in
                completion(existing)
            }
            return nil
        }

        let startGeneration = currentTrimGeneration()

        if let html {
            let cancelled = CancellationToken()
            let operation = BlockOperation()
            operation.addExecutionBlock { [weak self, weak operation] in
                guard let self, let operation, !operation.isCancelled, !cancelled.isCancelled else {
                    return
                }
                let document: RichTextDocument? = autoreleasepool {
                    CrossPasteFFI.parseHtmlPreview(
                        html: html,
                        maxLines: DisplayTextBounds.limits.cardRichTextMaxLines,
                        maxChars: DisplayTextBounds.limits.cardRichTextMaxChars
                    )
                }
                guard !operation.isCancelled,
                      !cancelled.isCancelled,
                      self.currentTrimGeneration() == startGeneration
                else {
                    return
                }
                guard let document else {
                    Task { @MainActor in
                        guard !cancelled.isCancelled else { return }
                        completion(nil)
                    }
                    return
                }
                Task { @MainActor [weak self] in
                    guard let self,
                          !cancelled.isCancelled,
                          self.currentTrimGeneration() == startGeneration
                    else { return }
                    let baseFont = CrossPasteFontResolver.nsFont(familyName: fontFamily, size: fontSize, weight: .regular)
                    let defaultTextColor = defaultTextColorArgb.map { NSColor(argb: UInt32(bitPattern: $0)) } ?? .labelColor
                    let rendered = RichTextAttributedAdapter.toAttributedString(
                        document: document,
                        baseFont: baseFont,
                        defaultTextColor: defaultTextColor,
                        lineHeightMultiple: 1.25,
                        alreadyNormalized: true
                    )
                    self.storeRendered(rendered, forKey: cacheKey, expectedGeneration: startGeneration)
                    completion(rendered)
                }
            }
            queue.addOperation(operation)
            return ImageLoadToken { [weak operation] in
                cancelled.cancel()
                operation?.cancel()
            }
        }

        if let rtf {
            let cancelled = CancellationToken()
            let operation = BlockOperation()
            operation.addExecutionBlock { [weak self, weak operation] in
                guard let self, let operation, !operation.isCancelled, !cancelled.isCancelled else {
                    return
                }
                let prepared: (data: Data, hasExplicitFontTable: Bool)? = autoreleasepool {
                    guard let truncatedRtf = RtfPreviewTruncator.truncateForPreview(rtf) else {
                        return nil
                    }
                    let hasExplicitFontTable = RtfPreviewTruncator.hasExplicitFontTable(truncatedRtf)
                    let previewRtf = RtfPreviewTruncator.injectDefaultFontSize(truncatedRtf, fontSize: fontSize)
                    guard let data = previewRtf.data(using: .utf8) else {
                        return nil
                    }
                    return (data, hasExplicitFontTable)
                }
                guard !operation.isCancelled,
                      !cancelled.isCancelled,
                      self.currentTrimGeneration() == startGeneration
                else {
                    return
                }
                guard let prepared else {
                    Task { @MainActor in
                        guard !cancelled.isCancelled else { return }
                        completion(nil)
                    }
                    return
                }

                // AppKit's RTF importer runs on @MainActor on the already-bounded preview snippet.
                Task { @MainActor [weak self] in
                    guard let self,
                          !cancelled.isCancelled,
                          self.currentTrimGeneration() == startGeneration
                    else { return }
                    let parsed = try? NSAttributedString(
                        data: prepared.data,
                        options: [.documentType: NSAttributedString.DocumentType.rtf],
                        documentAttributes: nil
                    )
                    let baseFont = CrossPasteFontResolver.nsFont(familyName: fontFamily, size: fontSize, weight: .regular)
                    let finalResult: NSAttributedString? = parsed.map { raw in
                        let clamped = RtfPreviewTruncator.clampAttributedStringForPreview(raw)
                        let mutable = NSMutableAttributedString(attributedString: clamped)
                        let fullRange = NSRange(location: 0, length: mutable.length)
                        mutable.enumerateAttribute(.font, in: fullRange, options: []) { value, range, _ in
                            guard let runFont = value as? NSFont else {
                                mutable.addAttribute(.font, value: baseFont, range: range)
                                return
                            }
                            if !prepared.hasExplicitFontTable {
                                let traits = runFont.fontDescriptor.symbolicTraits
                                let isBold = traits.contains(.bold)
                                let isItalic = traits.contains(.italic)
                                let targetSize = runFont.pointSize
                                let sizedBase = abs(targetSize - baseFont.pointSize) > 0.01
                                    ? CrossPasteFontResolver.nsFont(familyName: fontFamily, size: targetSize, weight: .regular)
                                    : baseFont
                                let styled = RichTextAttributedAdapter.fontWithTraits(
                                    baseFont: sizedBase,
                                    bold: isBold,
                                    italic: isItalic
                                )
                                mutable.addAttribute(.font, value: styled, range: range)
                            }
                        }
                        if let defaultTextColorArgb {
                            let defaultColor = NSColor(argb: UInt32(bitPattern: defaultTextColorArgb))
                            mutable.enumerateAttribute(.foregroundColor, in: fullRange, options: []) { value, range, _ in
                                if value == nil {
                                    mutable.addAttribute(.foregroundColor, value: defaultColor, range: range)
                                }
                            }
                        }
                        mutable.enumerateAttribute(.paragraphStyle, in: fullRange, options: []) { value, range, _ in
                            let style = (value as? NSParagraphStyle)?.mutableCopy() as? NSMutableParagraphStyle ?? NSMutableParagraphStyle()
                            if style.lineHeightMultiple == 0 {
                                style.lineHeightMultiple = 1.25
                                mutable.addAttribute(.paragraphStyle, value: style, range: range)
                            }
                        }
                        return mutable
                    }
                    if let finalResult {
                        self.storeRendered(finalResult, forKey: cacheKey, expectedGeneration: startGeneration)
                    }
                    completion(finalResult)
                }
            }
            queue.addOperation(operation)
            return ImageLoadToken { [weak operation] in
                cancelled.cancel()
                operation?.cancel()
            }
        }

        Task { @MainActor in
            completion(nil)
        }
        return nil
    }
}
