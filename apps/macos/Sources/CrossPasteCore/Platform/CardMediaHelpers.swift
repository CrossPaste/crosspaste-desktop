import AppKit
import AVFoundation
import CrossPasteFFI
import Foundation
import ImageIO
import QuickLookThumbnailing
import SwiftUI
import UniformTypeIdentifiers
import Vision

// MARK: - Rich Text (HTML / RTF) Preview Cache (WebKit-Free)

// MARK: - Bounded RTF Preview Truncator (off-main-thread, prevents MainActor stalls on large RTF)

public enum RtfPreviewTruncator {
    public static let maxPreviewLines = 20
    public static let maxPreviewChars = 1600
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

    /// Preview bounds for card rendering (cards render with `.lineLimit(9)`, so clamping parsed
    /// HTML documents to 12 paragraphs / 600 characters off the main thread preserves visual
    /// fidelity at all window heights while slashing per-card `AttributedString` dictionary
    /// allocations and main-thread conversion cost by ~8–10×).
    public static let maxHtmlPreviewParagraphs = 12
    public static let maxHtmlPreviewChars = 600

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

    /// Clamps a normalized `RichTextDocument` to card preview bounds (`maxParagraphs` paragraphs
    /// and `maxChars` characters total) off the main thread before AppKit/SwiftUI attribute runs
    /// are materialized.
    public static func clampDocumentForPreview(
        _ document: RichTextDocument,
        maxParagraphs: Int = maxHtmlPreviewParagraphs,
        maxChars: Int = maxHtmlPreviewChars
    ) -> RichTextDocument {
        guard maxParagraphs > 0, maxChars > 0, !document.paragraphs.isEmpty else {
            return RichTextDocument(paragraphs: [RichTextParagraph(runs: [])])
        }
        var outParagraphs: [RichTextParagraph] = []
        outParagraphs.reserveCapacity(min(document.paragraphs.count, maxParagraphs))
        var remainingChars = maxChars

        for (index, paragraph) in document.paragraphs.enumerated() {
            if outParagraphs.count >= maxParagraphs || remainingChars <= 0 {
                break
            }
            if index > 0 {
                remainingChars -= 1 // account for '\n' separator
                if remainingChars <= 0 {
                    break
                }
            }
            if paragraph.runs.isEmpty {
                outParagraphs.append(RichTextParagraph(runs: []))
                continue
            }
            var clampedRuns: [RichTextRun] = []
            clampedRuns.reserveCapacity(paragraph.runs.count)
            for run in paragraph.runs {
                guard !run.text.isEmpty else { continue }
                if remainingChars <= 0 {
                    break
                }
                let runCount = run.text.count
                if runCount <= remainingChars {
                    clampedRuns.append(run)
                    remainingChars -= runCount
                } else {
                    let prefixText = String(run.text.prefix(remainingChars))
                    if !prefixText.isEmpty {
                        clampedRuns.append(RichTextRun(text: prefixText, style: run.style))
                    }
                    remainingChars = 0
                    break
                }
            }
            outParagraphs.append(RichTextParagraph(runs: clampedRuns))
        }

        if outParagraphs.isEmpty {
            outParagraphs.append(RichTextParagraph(runs: []))
        }
        return RichTextDocument(paragraphs: outParagraphs)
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
                let document = autoreleasepool {
                    Self.clampDocumentForPreview(CrossPasteFFI.parseHtmlToRichText(html: html))
                }
                guard !operation.isCancelled,
                      !cancelled.isCancelled,
                      self.currentTrimGeneration() == startGeneration
                else {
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

// MARK: - Native File Type Helpers & File Icon Cache

/// Resolved macOS action when clicking `Open` / `Edit` on a clipboard card, matching Kotlin
/// `DesktopUISupport.openPasteData`.
public enum PasteOpenAction: Equatable, Sendable {
    case openURL(URL)
    case openColorPicker(pasteId: Int64, initialArgb: Int32)
    case openRtfTempFile(pasteId: Int64)
    case openFileWithDefaultApp(path: String)
    case revealInFinder(path: String)
    case openBubbleEditor(pasteId: Int64)
    case openDetail(pasteId: Int64)
    case fileNotFound
    case invalidURL(String)
}

public enum PasteFileKindHelper {
    /// Image extensions previewable directly by default OS apps, matching Kotlin `FileUtils.canPreviewImage`.
    private static let previewableImageExtensions: Set<String> = [
        "png", "jpg", "jpeg", "gif", "webp", "bmp", "tif", "tiff", "heic", "heif", "ico", "svg",
    ]

    public static func canPreviewImage(path: String) -> Bool {
        let ext = (path as NSString).pathExtension.lowercased()
        return previewableImageExtensions.contains(ext)
    }

    public static func shouldOpenDirectly(path: String, isDirectory: Bool = false) -> Bool {
        guard !isDirectory else { return false }
        return canPreviewImage(path: path) || VideoThumbnailCache.isVideoFile(path: path)
    }

    /// Normalizes a raw URL string similarly to Kotlin `UrlUtils.normalizeUrl`.
    public static func normalizedURL(from raw: String) -> URL? {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return nil }
        if let url = URL(string: trimmed), let scheme = url.scheme, !scheme.isEmpty {
            return url
        }
        return URL(string: "https://\(trimmed)")
    }

    /// Resolves the 1:1 Kotlin `DesktopUISupport.openPasteData` action for a paste card.
    public static func resolveOpenAction(
        for card: PasteCardViewModel,
        resolvedFilePaths: [String]? = nil,
        fileExists: (String) -> Bool = { FileManager.default.fileExists(atPath: $0) },
        isDirectory: (String) -> Bool = { path in
            var isDir: ObjCBool = false
            return FileManager.default.fileExists(atPath: path, isDirectory: &isDir) && isDir.boolValue
        }
    ) -> PasteOpenAction {
        switch card.kind {
        case .text, .html:
            return .openBubbleEditor(pasteId: card.id)
        case .color:
            return .openColorPicker(
                pasteId: card.id,
                initialArgb: card.colorArgb ?? Int32(bitPattern: 0xFF80_8080)
            )
        case .url:
            let raw = card.urlRaw ?? card.preview
            if let url = normalizedURL(from: raw) {
                return .openURL(url)
            }
            return .invalidURL(raw)
        case .rtf:
            return .openRtfTempFile(pasteId: card.id)
        case .image:
            let candidates = (resolvedFilePaths?.isEmpty == false ? resolvedFilePaths! : [card.thumbnailPath ?? card.primaryFilePath].compactMap { $0 })
            guard let first = candidates.first, fileExists(first) else {
                return .fileNotFound
            }
            let totalCount = max(candidates.count, Int(card.fileCount ?? 1))
            if totalCount == 1 {
                return .openFileWithDefaultApp(path: first)
            }
            return .revealInFinder(path: first)
        case .file:
            let candidates = (resolvedFilePaths?.isEmpty == false ? resolvedFilePaths! : [card.primaryFilePath].compactMap { $0 })
            guard let first = candidates.first, fileExists(first) else {
                return .fileNotFound
            }
            if shouldOpenDirectly(path: first, isDirectory: isDirectory(first)) {
                return .openFileWithDefaultApp(path: first)
            }
            return .revealInFinder(path: first)
        case .unknown:
            return .openDetail(pasteId: card.id)
        }
    }
}

/// Caches macOS native file/folder/extension icons via `NSWorkspace` for File paste cards,
/// supporting off-main-thread resolution so scrolling file cards into view never stalls on disk
/// `stat()` or LaunchServices IPC.
public final class FileIconCache: @unchecked Sendable {
    public static let shared = FileIconCache()

    private final class InFlightIconRequest {
        let operation: BlockOperation
        var hasStarted = false
        var waiters: [UUID: @MainActor (NSImage) -> Void]

        init(operation: BlockOperation, waiters: [UUID: @MainActor (NSImage) -> Void]) {
            self.operation = operation
            self.waiters = waiters
        }
    }

    private let cache = NSCache<NSString, NSImage>()
    private let extensionCache = NSCache<NSString, NSImage>()
    private let lock = NSLock()
    private var inFlight: [String: InFlightIconRequest] = [:]
    private var _loadRequestCount: Int = 0
    private let queue: OperationQueue = {
        let q = OperationQueue()
        q.name = "com.crosspaste.macos.file-icon"
        q.qualityOfService = .userInitiated
        q.maxConcurrentOperationCount = 2
        return q
    }()

    public init() {
        cache.countLimit = 32
        cache.totalCostLimit = 2 * 1024 * 1024
        extensionCache.countLimit = 32
        extensionCache.totalCostLimit = 1 * 1024 * 1024
    }

    public func trim() {
        cache.removeAllObjects()
        extensionCache.removeAllObjects()
    }

    var loadRequestCountForTesting: Int {
        lock.lock()
        defer { lock.unlock() }
        return _loadRequestCount
    }

    private static func rasterizeIcon(_ icon: NSImage, pointSize: CGFloat) -> (image: NSImage, cost: Int) {
        let clampedPointSize = max(pointSize, 1)
        let targetSize = NSSize(width: clampedPointSize, height: clampedPointSize)
        let pixelEdge = max(Int((clampedPointSize * 2.0).rounded()), 1)
        var proposedRect = NSRect(origin: .zero, size: targetSize)

        if let cgImage = icon.cgImage(forProposedRect: &proposedRect, context: nil, hints: nil) {
            if cgImage.width <= pixelEdge && cgImage.height <= pixelEdge {
                let singleRep = NSImage(cgImage: cgImage, size: targetSize)
                return (singleRep, max(cgImage.bytesPerRow * cgImage.height, 1))
            }
            let colorSpace = CGColorSpace(name: CGColorSpace.sRGB) ?? CGColorSpaceCreateDeviceRGB()
            if let ctx = CGContext(
                data: nil,
                width: pixelEdge,
                height: pixelEdge,
                bitsPerComponent: 8,
                bytesPerRow: 0,
                space: colorSpace,
                bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
            ) {
                ctx.interpolationQuality = .high
                ctx.draw(cgImage, in: CGRect(x: 0, y: 0, width: pixelEdge, height: pixelEdge))
                if let downsampled = ctx.makeImage() {
                    let singleRep = NSImage(cgImage: downsampled, size: targetSize)
                    return (singleRep, max(downsampled.bytesPerRow * downsampled.height, 1))
                }
            }
        }

        let fallback = (icon.copy() as? NSImage) ?? icon
        fallback.size = targetSize
        return (fallback, max(pixelEdge * pixelEdge * 4, 1))
    }

    private static func cacheKey(forPath path: String?, pointSize: CGFloat) -> String {
        if let path, !path.isEmpty {
            return "\(path)#\(Int(pointSize.rounded()))"
        }
        return "generic#\(Int(pointSize.rounded()))"
    }

    /// Lock-free in-memory lookup with zero filesystem I/O.
    public func cachedIcon(forPath path: String?, pointSize: CGFloat = 76) -> NSImage? {
        cache.object(forKey: Self.cacheKey(forPath: path, pointSize: pointSize) as NSString)
    }

    /// Fast extension-based icon fallback that never touches the filesystem.
    public func placeholderIcon(forPath path: String?, pointSize: CGFloat = 76) -> NSImage {
        let sizeBucket = Int(pointSize.rounded())
        let ext = path.map { ($0 as NSString).pathExtension.lowercased() } ?? ""
        let key = "\(ext.isEmpty ? "data" : ext)#\(sizeBucket)" as NSString
        if let cached = extensionCache.object(forKey: key) {
            return cached
        }
        let icon: NSImage
        if !ext.isEmpty, let type = UTType(filenameExtension: ext) {
            icon = NSWorkspace.shared.icon(for: type)
        } else {
            icon = NSWorkspace.shared.icon(for: .data)
        }
        let (sized, cost) = Self.rasterizeIcon(icon, pointSize: pointSize)
        extensionCache.setObject(sized, forKey: key, cost: cost)
        return sized
    }

    /// Resolves the exact file/folder icon asynchronously, automatically cancelling this waiter
    /// when the enclosing Swift `Task` is cancelled.
    public func loadIcon(
        forPath path: String?,
        pointSize: CGFloat = 76
    ) async -> NSImage? {
        if let cached = cachedIcon(forPath: path, pointSize: pointSize) {
            return cached
        }
        if Task.isCancelled {
            return nil
        }
        final class State: @unchecked Sendable {
            private let lock = NSLock()
            private var isCancelled = false
            private var token: ImageLoadToken?
            private var continuation: CheckedContinuation<NSImage?, Never>?

            func attach(_ cont: CheckedContinuation<NSImage?, Never>) -> Bool {
                lock.lock()
                if isCancelled {
                    lock.unlock()
                    cont.resume(returning: nil)
                    return false
                }
                continuation = cont
                lock.unlock()
                return true
            }

            func setToken(_ tok: ImageLoadToken) {
                lock.lock()
                if isCancelled {
                    lock.unlock()
                    tok.cancel()
                    return
                }
                token = tok
                lock.unlock()
            }

            func resume(_ image: NSImage?) {
                lock.lock()
                let cont = continuation
                continuation = nil
                token = nil
                lock.unlock()
                cont?.resume(returning: image)
            }

            func cancel() {
                lock.lock()
                isCancelled = true
                let tok = token
                token = nil
                let cont = continuation
                continuation = nil
                lock.unlock()
                tok?.cancel()
                cont?.resume(returning: nil)
            }
        }
        let state = State()
        return await withTaskCancellationHandler {
            await withCheckedContinuation { continuation in
                guard state.attach(continuation) else { return }
                let token = loadIcon(forPath: path, pointSize: pointSize) { resolved in
                    state.resume(resolved)
                }
                if let token {
                    state.setToken(token)
                }
            }
        } onCancel: {
            state.cancel()
        }
    }

    /// Resolves the exact file/folder icon off the main thread with singleflight coalescing and
    /// per-waiter cancellation.
    @discardableResult
    public func loadIcon(
        forPath path: String?,
        pointSize: CGFloat = 76,
        completion: @escaping @MainActor (NSImage) -> Void
    ) -> ImageLoadToken? {
        let key = Self.cacheKey(forPath: path, pointSize: pointSize)
        if let cached = cache.object(forKey: key as NSString) {
            Task { @MainActor in
                completion(cached)
            }
            return nil
        }

        let waiterId = UUID()
        lock.lock()
        _loadRequestCount += 1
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

            let (resolved, cost) = autoreleasepool {
                self.resolveSyncWithCost(forPath: path, pointSize: pointSize)
            }
            self.cache.setObject(resolved, forKey: key as NSString, cost: cost)

            self.lock.lock()
            let callbacks: [@MainActor (NSImage) -> Void]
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
                    callback(resolved)
                }
            }
        }
        inFlight[key] = InFlightIconRequest(operation: operation, waiters: [waiterId: completion])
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

    public func icon(forPath path: String?, pointSize: CGFloat = 76) -> NSImage {
        let key = Self.cacheKey(forPath: path, pointSize: pointSize)
        if let cached = cache.object(forKey: key as NSString) {
            return cached
        }
        let (sized, cost) = resolveSyncWithCost(forPath: path, pointSize: pointSize)
        cache.setObject(sized, forKey: key as NSString, cost: cost)
        return sized
    }

    private func resolveSyncWithCost(forPath path: String?, pointSize: CGFloat) -> (NSImage, Int) {
        let icon: NSImage
        if let path, !path.isEmpty, FileManager.default.fileExists(atPath: path) {
            icon = NSWorkspace.shared.icon(forFile: path)
        } else if let path, !path.isEmpty {
            let ext = (path as NSString).pathExtension.lowercased()
            if !ext.isEmpty, let type = UTType(filenameExtension: ext) {
                icon = NSWorkspace.shared.icon(for: type)
            } else {
                icon = NSWorkspace.shared.icon(for: .data)
            }
        } else {
            icon = NSWorkspace.shared.icon(for: .data)
        }

        return Self.rasterizeIcon(icon, pointSize: pointSize)
    }
}

// MARK: - Animated Image (GIF / Animated WebP) Support

public enum AnimatedImageDetector {
    public static func isAnimatedImage(atPath path: String) -> Bool {
        let ext = (path as NSString).pathExtension.lowercased()
        guard ext == "gif" || ext == "webp" || ext == "apng" || ext == "png" else {
            return false
        }
        let url = URL(fileURLWithPath: path)
        guard let source = CGImageSourceCreateWithURL(url as CFURL, nil) else {
            return false
        }
        return CGImageSourceGetCount(source) > 1
    }
}

/// Native AppKit `NSImageView` wrapper with `animates = true` for smooth GIF/animated WebP playback.
public struct AnimatedImageView: NSViewRepresentable {
    public let path: String

    public init(path: String) {
        self.path = path
    }

    public func makeNSView(context: Context) -> NSImageView {
        let view = NSImageView()
        view.imageScaling = .scaleProportionallyDown
        view.imageAlignment = .alignCenter
        view.animates = true
        view.canDrawSubviewsIntoLayer = true
        view.wantsLayer = true
        view.layer?.masksToBounds = true
        return view
    }

    public func updateNSView(_ nsView: NSImageView, context: Context) {
        if context.coordinator.loadedPath != path {
            context.coordinator.loadedPath = path
            nsView.image = NSImage(contentsOfFile: path)
            nsView.animates = true
        }
    }

    public func makeCoordinator() -> Coordinator {
        Coordinator()
    }

    public final class Coordinator {
        var loadedPath: String?
    }
}

// MARK: - Video Thumbnail Cache & Extension Check

public final class VideoThumbnailCache: @unchecked Sendable {
    public static let shared = VideoThumbnailCache()

    private final class InFlightVideoRequest {
        let operation: BlockOperation
        var hasStarted = false
        var waiters: [UUID: @MainActor (NSImage?) -> Void]

        init(operation: BlockOperation, waiters: [UUID: @MainActor (NSImage?) -> Void]) {
            self.operation = operation
            self.waiters = waiters
        }
    }

    private let cache = NSCache<NSString, NSImage>()
    private let lock = NSLock()
    private var inFlight: [String: InFlightVideoRequest] = [:]
    private var _loadRequestCount: Int = 0
    private let queue: OperationQueue = {
        let q = OperationQueue()
        q.name = "com.crosspaste.macos.video-thumb"
        q.qualityOfService = .userInitiated
        q.maxConcurrentOperationCount = 2
        return q
    }()

    public init(countLimit: Int = 24, totalCostLimit: Int = 12 * 1024 * 1024) {
        cache.countLimit = max(countLimit, 1)
        cache.totalCostLimit = max(totalCostLimit, 1)
    }

    public func trim() {
        cache.removeAllObjects()
    }

    public static func isVideoFile(path: String) -> Bool {
        CrossPasteFFI.isVideoFilePath(path: path)
    }

    public func cachedThumbnail(forPath path: String) -> NSImage? {
        cache.object(forKey: path as NSString)
    }

    var loadRequestCountForTesting: Int {
        lock.lock()
        defer { lock.unlock() }
        return _loadRequestCount
    }

    func storeForTesting(_ image: NSImage, forPath path: String) {
        cache.setObject(
            image,
            forKey: path as NSString,
            cost: ImageCache.estimatedBitmapCost(for: image)
        )
    }

    /// Generates a video thumbnail off the main thread using `QLThumbnailGenerator` first
    /// (1:1 with Kotlin `MacosApi.swift:createVideoThumbnail`, supporting MKV/AVI/WebM/FLV/etc.
    /// when QuickLook plugins exist) with `AVAssetImageGenerator` fallback, coalescing concurrent
    /// requests for the same path and supporting per-waiter cancellation.
    @discardableResult
    public func loadThumbnail(
        path: String,
        maxPixelSize: CGFloat = 512,
        completion: @escaping @MainActor (NSImage?) -> Void
    ) -> ImageLoadToken? {
        if let existing = cache.object(forKey: path as NSString) {
            Task { @MainActor in
                completion(existing)
            }
            return nil
        }

        let waiterId = UUID()
        lock.lock()
        _loadRequestCount += 1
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

            let image: NSImage? = autoreleasepool {
                let url = URL(fileURLWithPath: path)
                return Self.generateViaQuickLook(url: url, maxPixelSize: maxPixelSize)
                    ?? Self.generateViaAVFoundation(url: url, maxPixelSize: maxPixelSize)
            }
            if let image {
                self.cache.setObject(
                    image,
                    forKey: path as NSString,
                    cost: ImageCache.estimatedBitmapCost(for: image)
                )
            }

            self.lock.lock()
            let callbacks: [@MainActor (NSImage?) -> Void]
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
                    callback(image)
                }
            }
        }
        inFlight[path] = InFlightVideoRequest(operation: operation, waiters: [waiterId: completion])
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

    private static func generateViaQuickLook(url: URL, maxPixelSize: CGFloat) -> NSImage? {
        final class Box: @unchecked Sendable {
            private let lock = NSLock()
            private var image: NSImage?
            func set(_ img: NSImage?) {
                lock.lock()
                image = img
                lock.unlock()
            }
            func get() -> NSImage? {
                lock.lock()
                defer { lock.unlock() }
                return image
            }
        }

        let edge = max(maxPixelSize, 200)
        let request = QLThumbnailGenerator.Request(
            fileAt: url,
            size: CGSize(width: edge, height: edge),
            scale: 1.0,
            representationTypes: .thumbnail
        )
        let semaphore = DispatchSemaphore(value: 0)
        let box = Box()
        QLThumbnailGenerator.shared.generateBestRepresentation(for: request) { rep, _ in
            if let rep, rep.type == .thumbnail {
                let cg = rep.cgImage
                box.set(NSImage(cgImage: cg, size: NSSize(width: cg.width, height: cg.height)))
            }
            semaphore.signal()
        }
        _ = semaphore.wait(timeout: .now() + 3.0)
        return box.get()
    }

    private static func generateViaAVFoundation(url: URL, maxPixelSize: CGFloat) -> NSImage? {
        let asset = AVURLAsset(url: url)
        let generator = AVAssetImageGenerator(asset: asset)
        generator.appliesPreferredTrackTransform = true
        generator.maximumSize = CGSize(width: maxPixelSize, height: maxPixelSize)
        let time = CMTime(seconds: 0.1, preferredTimescale: 600)
        guard let cgImage = try? generator.copyCGImage(at: time, actualTime: nil) else {
            return nil
        }
        return NSImage(cgImage: cgImage, size: NSSize(width: cgImage.width, height: cgImage.height))
    }
}

// MARK: - Image OCR Service (macOS Vision framework)

/// Determines whether an image clipboard card can invoke macOS Apple Vision raster OCR.
public enum MacOSOCREligibility {
    /// Raster image extensions decodable by Apple ImageIO (`CGImageSource`) and Vision
    /// (`VNImageRequestHandler`). Vector formats such as `.svg` and non-image files are excluded.
    public static let supportedRasterExtensions: Set<String> = [
        "png", "jpg", "jpeg", "jfif", "gif", "webp", "bmp",
        "tif", "tiff", "heic", "heif", "ico", "avif", "jp2",
    ]

    public static func regularFileExists(atPath path: String) -> Bool {
        var isDirectory: ObjCBool = false
        return FileManager.default.fileExists(atPath: path, isDirectory: &isDirectory)
            && !isDirectory.boolValue
    }

    public static func isSupportedRasterExtension(_ path: String?) -> Bool {
        guard let raw = path?.trimmingCharacters(in: .whitespacesAndNewlines), !raw.isEmpty else {
            return false
        }
        let ext = (raw as NSString).pathExtension.lowercased()
        return supportedRasterExtensions.contains(ext)
    }

    /// Returns `true` when `path` points to an existing regular file on disk whose extension is a
    /// Vision-supported raster image format.
    public static func isEligibleImagePath(
        _ path: String?,
        fileExists: (String) -> Bool = regularFileExists(atPath:)
    ) -> Bool {
        guard let raw = path?.trimmingCharacters(in: .whitespacesAndNewlines), !raw.isEmpty else {
            return false
        }
        guard isSupportedRasterExtension(raw) else {
            return false
        }
        return fileExists(raw)
    }

    /// Returns `true` when `card` should expose the `Extract text` context menu action:
    /// - Excludes non-image cards and still-loading placeholders.
    /// - For multi-image cards with resolved `batchFilePaths`, requires at least one existing
    ///   Vision-supported raster image file in the batch (mixed raster + SVG batches stay eligible;
    ///   pure-SVG or missing-file batches are excluded).
    /// - Otherwise verifies that `thumbnailPath` or `primaryFilePath` exists on disk and has a
    ///   Vision-supported raster extension.
    public static func canExtractText(
        card: PasteCardViewModel,
        batchFilePaths: [String]? = nil,
        fileExists: (String) -> Bool = regularFileExists(atPath:)
    ) -> Bool {
        guard !card.isLoading, card.kind == .image else {
            return false
        }

        if let batchFilePaths, !batchFilePaths.isEmpty {
            return batchFilePaths.contains { isEligibleImagePath($0, fileExists: fileExists) }
        }

        let candidates = [card.thumbnailPath, card.primaryFilePath].compactMap { $0 }
        return candidates.contains { isEligibleImagePath($0, fileExists: fileExists) }
    }
}

/// Language selection mode for macOS system Apple Vision OCR.
public enum MacOSOCRLanguageMode: String, Hashable, Sendable {
    case auto
    case custom
}

/// Complete macOS-local Apple Vision OCR configuration.
public struct MacOSOCRConfig: Equatable, Sendable {
    public var mode: MacOSOCRLanguageMode
    public var preferredLanguages: [String]
    public var usesLanguageCorrection: Bool

    public init(
        mode: MacOSOCRLanguageMode = .auto,
        preferredLanguages: [String] = [],
        usesLanguageCorrection: Bool = true
    ) {
        self.mode = mode
        self.preferredLanguages = preferredLanguages
        self.usesLanguageCorrection = usesLanguageCorrection
    }
}

/// Script compatibility buckets matching Apple Vision `VNRecognizeTextRequest` Revision 3 recognizers.
public enum VisionOCRScriptFamily: Hashable, Sendable {
    case english
    case latinCyrillic
    case chineseJapanese
    case korean
    case arabic
    case thai
    case devanagari
    case other(String)

    /// Whether Apple Vision's recognizer for this non-Latin script family reliably preserves
    /// English text when placed ahead of `en-*` with `automaticallyDetectsLanguage = false`.
    /// Devanagari (`hi-IN`, `mr-IN`) drops or corrupts English in fixed mode, and unknown future
    /// scripts conservatively fall back to automatic detection when paired with English.
    public var supportsCoexistingEnglish: Bool {
        switch self {
        case .chineseJapanese, .korean, .arabic, .thai:
            return true
        case .english, .latinCyrillic, .devanagari, .other:
            return false
        }
    }
}

/// Resolved execution strategy for a macOS Apple Vision text recognition request.
public enum VisionOCRRequestStrategy: Equatable, Sendable {
    /// Automatic language detection (user chose Auto-detect or left Custom empty).
    case automatic
    /// Explicit recognition languages (`automaticallyDetectsLanguage = false`).
    /// For a single non-Latin script paired with English, non-Latin languages are placed first so
    /// Vision selects the script-capable recognizer (which also recognizes English).
    case preferred([String])
    /// Selected languages span incompatible Vision script families (e.g. Chinese + Korean, or
    /// Chinese + German); falls back to automatic detection so no selected language is dropped.
    case automaticMultiScriptFallback([String])
}

/// macOS-local Apple Vision OCR preferences stored in `UserDefaults`.
/// Keeps macOS Vision configuration isolated from the cross-platform `appConfig.json` `ocrLanguage`
/// field (which Kotlin Desktop uses for Tesseract `.traineddata` filenames), while transparently
/// reading any legacy Kotlin `ocrLanguage` value until the user edits OCR preferences on macOS.
public enum MacOSOCRPreferences {
    public static let languageModeKey = "crosspaste.macos.ocr.languageMode"
    public static let preferredLanguagesKey = "crosspaste.macos.ocr.preferredLanguages"
    public static let usesLanguageCorrectionKey = "crosspaste.macos.ocr.usesLanguageCorrection"

    public static func usesLanguageCorrection(in defaults: UserDefaults = .standard) -> Bool {
        if let stored = defaults.object(forKey: usesLanguageCorrectionKey) as? Bool {
            return stored
        }
        return true
    }

    public static func setUsesLanguageCorrection(_ enabled: Bool, in defaults: UserDefaults = .standard) {
        defaults.set(enabled, forKey: usesLanguageCorrectionKey)
    }

    public static func hasExplicitLanguagePreference(in defaults: UserDefaults = .standard) -> Bool {
        defaults.string(forKey: languageModeKey) != nil
    }

    /// Loads effective macOS Vision OCR configuration from `UserDefaults`, falling back to a
    /// read-only one-way migration of `legacyOcrLanguage` when no macOS preference has been saved.
    public static func load(
        legacyOcrLanguage: String = "",
        in defaults: UserDefaults = .standard,
        supportedLanguages: [String]? = nil
    ) -> MacOSOCRConfig {
        let correction = usesLanguageCorrection(in: defaults)
        if let rawMode = defaults.string(forKey: languageModeKey),
           let mode = MacOSOCRLanguageMode(rawValue: rawMode)
        {
            let stored = defaults.stringArray(forKey: preferredLanguagesKey) ?? []
            let normalized = VisionOCRLanguageCatalog.normalizeLanguages(
                stored,
                supportedLanguages: supportedLanguages
            )
            return MacOSOCRConfig(
                mode: mode,
                preferredLanguages: normalized,
                usesLanguageCorrection: correction
            )
        }

        let migrated = VisionOCRLanguageCatalog.resolvePreferredLanguages(
            from: legacyOcrLanguage,
            supportedLanguages: supportedLanguages
        )
        return MacOSOCRConfig(
            mode: migrated.isEmpty ? .auto : .custom,
            preferredLanguages: migrated,
            usesLanguageCorrection: correction
        )
    }

    public static func saveMode(
        _ mode: MacOSOCRLanguageMode,
        preservingLanguages languages: [String],
        in defaults: UserDefaults = .standard,
        supportedLanguages: [String]? = nil
    ) {
        let normalized = VisionOCRLanguageCatalog.normalizeLanguages(
            languages,
            supportedLanguages: supportedLanguages
        )
        defaults.set(mode.rawValue, forKey: languageModeKey)
        defaults.set(normalized, forKey: preferredLanguagesKey)
    }

    public static func savePreferredLanguages(
        _ languages: [String],
        in defaults: UserDefaults = .standard,
        supportedLanguages: [String]? = nil
    ) {
        saveMode(
            .custom,
            preservingLanguages: languages,
            in: defaults,
            supportedLanguages: supportedLanguages
        )
    }
}

/// Dynamic Apple Vision recognition-language helper for macOS.
/// Queries system-supported BCP-47 languages directly from `VNRecognizeTextRequest` and
/// transparently normalizes legacy Kotlin Tesseract codes if present in migrated settings.
public enum VisionOCRLanguageCatalog {
    private static let legacyCodeMap: [String: String] = [
        "deu": "de-DE",
        "eng": "en-US",
        "spa": "es-ES",
        "fra": "fr-FR",
        "kor": "ko-KR",
        "jpn": "ja-JP",
        "por": "pt-BR",
        "chi_sim": "zh-Hans",
        "chi_tra": "zh-Hant",
    ]

    private static let latinCyrillicPrimaryCodes: Set<String> = [
        "fr", "it", "de", "es", "pt", "ru", "uk", "vi", "tr", "id",
        "cs", "da", "nl", "no", "nn", "nb", "ms", "pl", "ro", "sv", "fi",
    ]

    private static let cachedSystemLanguages: [String] = {
        let request = VNRecognizeTextRequest()
        request.recognitionLevel = .accurate
        return (try? request.supportedRecognitionLanguages()) ?? []
    }()

    /// Returns all BCP-47 language codes supported by macOS Apple Vision (`.accurate`).
    public static func systemSupportedLanguages() -> [String] {
        cachedSystemLanguages
    }

    /// Classifies an Apple Vision BCP-47 code into its script recognizer compatibility bucket.
    public static func scriptFamily(for languageCode: String) -> VisionOCRScriptFamily {
        let primary = String(languageCode.split(whereSeparator: { $0 == "-" || $0 == "_" }).first ?? "")
            .lowercased()
        switch primary {
        case "en":
            return .english
        case "zh", "yue", "ja":
            return .chineseJapanese
        case "ko":
            return .korean
        case "ar", "ars":
            return .arabic
        case "th":
            return .thai
        case "hi", "mr":
            return .devanagari
        default:
            if latinCyrillicPrimaryCodes.contains(primary) {
                return .latinCyrillic
            }
            return .other(primary)
        }
    }

    /// Normalizes a list of language tokens (BCP-47 or legacy Tesseract codes) against system-supported
    /// Apple Vision languages, preserving order and deduplicating.
    public static func normalizeLanguages(
        _ tokens: [String],
        supportedLanguages: [String]? = nil
    ) -> [String] {
        let supported = supportedLanguages ?? cachedSystemLanguages
        var canonicalByLower: [String: String] = [:]
        for code in supported {
            canonicalByLower[code.lowercased()] = code
        }

        var seen = Set<String>()
        var result: [String] = []
        for token in tokens {
            let trimmed = token.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !trimmed.isEmpty else { continue }
            let mapped = legacyCodeMap[trimmed.lowercased()] ?? trimmed
            if let canonical = canonicalByLower[mapped.lowercased()],
               seen.insert(canonical).inserted
            {
                result.append(canonical)
            }
        }
        return result
    }

    /// Resolves `+`-delimited `ocrLanguage` config into ordered, deduplicated Apple Vision
    /// BCP-47 codes supported by the current macOS system. Returns `[]` when empty or when
    /// no supported preferred languages are present.
    public static func resolvePreferredLanguages(
        from raw: String,
        supportedLanguages: [String]? = nil
    ) -> [String] {
        let tokens = raw.split(separator: "+").map(String.init)
        return normalizeLanguages(tokens, supportedLanguages: supportedLanguages)
    }

    /// Computes the safe Apple Vision request strategy for the selected mode and preferred languages.
    ///
    /// Apple Vision locks `.accurate` recognition to the script family of `recognitionLanguages[0]`
    /// whenever `automaticallyDetectsLanguage == false`. Putting English ahead of a non-Latin language
    /// (e.g. `["en-US", "zh-Hans"]`) causes Vision to drop non-Latin text silently, while combining
    /// incompatible script families (e.g. Chinese + Korean, or Chinese + German) cannot be covered
    /// simultaneously without automatic detection.
    public static func resolveRequestStrategy(
        mode: MacOSOCRLanguageMode,
        preferredLanguages: [String],
        supportedLanguages: [String]? = nil
    ) -> VisionOCRRequestStrategy {
        guard mode == .custom else { return .automatic }
        let normalized = normalizeLanguages(
            preferredLanguages,
            supportedLanguages: supportedLanguages
        )
        guard !normalized.isEmpty else { return .automatic }

        var english: [String] = []
        var latinCyrillic: [String] = []
        var nonLatin: [String] = []
        var nonLatinFamilies = Set<VisionOCRScriptFamily>()

        for code in normalized {
            let family = scriptFamily(for: code)
            switch family {
            case .english:
                english.append(code)
            case .latinCyrillic:
                latinCyrillic.append(code)
            default:
                nonLatin.append(code)
                nonLatinFamilies.insert(family)
            }
        }

        if nonLatin.isEmpty {
            // Pure English / Latin / Cyrillic list: Vision handles them together in exact priority order.
            return .preferred(normalized)
        }

        if latinCyrillic.isEmpty,
           nonLatinFamilies.count == 1,
           let family = nonLatinFamilies.first,
           english.isEmpty || family.supportsCoexistingEnglish
        {
            // Single non-Latin script family (alone, or paired with English when Vision's recognizer
            // reliably co-recognizes English): place non-Latin languages ahead of English while
            // preserving relative priority within each group.
            return .preferred(nonLatin + english)
        }

        // Multiple incompatible script families (e.g. Chinese + Korean, or Chinese + German):
        // fall back to system automatic language detection so none of the selected languages are lost.
        return .automaticMultiScriptFallback(normalized)
    }

    /// Returns a human-readable localized name for an Apple Vision language code.
    public static func displayName(for languageCode: String, localeCode: String) -> String {
        let locale = Locale(identifier: localeCode)
        if let localized = locale.localizedString(forIdentifier: languageCode),
           !localized.isEmpty,
           localized.caseInsensitiveCompare(languageCode) != .orderedSame
        {
            return localized
        }
        // Fallback for non-standard region codes returned by Vision (e.g. "vi-VT").
        let primary = String(languageCode.split(whereSeparator: { $0 == "-" || $0 == "_" }).first ?? "")
        if !primary.isEmpty,
           let byLanguage = locale.localizedString(forLanguageCode: primary),
           !byLanguage.isEmpty
        {
            return byLanguage
        }
        return languageCode
    }
}

public enum ImageOCRService {
    /// Creates the system Apple Vision text recognition request for `config`.
    public static func makeRecognitionRequest(
        config: MacOSOCRConfig,
        supportedLanguages: [String]? = nil
    ) -> VNRecognizeTextRequest {
        let request = VNRecognizeTextRequest()
        request.recognitionLevel = .accurate
        request.usesLanguageCorrection = config.usesLanguageCorrection
        let strategy = VisionOCRLanguageCatalog.resolveRequestStrategy(
            mode: config.mode,
            preferredLanguages: config.preferredLanguages,
            supportedLanguages: supportedLanguages
        )
        switch strategy {
        case .automatic, .automaticMultiScriptFallback:
            request.automaticallyDetectsLanguage = true
        case let .preferred(languages):
            request.automaticallyDetectsLanguage = false
            request.recognitionLanguages = languages
        }
        return request
    }

    /// Convenience overload reading macOS preferences (with read-only legacy Kotlin migration).
    public static func makeRecognitionRequest(
        legacyOcrLanguage: String = "",
        defaults: UserDefaults = .standard,
        supportedLanguages: [String]? = nil
    ) -> VNRecognizeTextRequest {
        let config = MacOSOCRPreferences.load(
            legacyOcrLanguage: legacyOcrLanguage,
            in: defaults,
            supportedLanguages: supportedLanguages
        )
        return makeRecognitionRequest(config: config, supportedLanguages: supportedLanguages)
    }

    private static func recognizeTextSync(atPath path: String, config: MacOSOCRConfig) throws -> String {
        let url = URL(fileURLWithPath: path)
        guard let source = CGImageSourceCreateWithURL(url as CFURL, nil),
              let cgImage = CGImageSourceCreateImageAtIndex(source, 0, nil)
        else {
            throw NSError(
                domain: "CrossPaste.OCR",
                code: 1,
                userInfo: [NSLocalizedDescriptionKey: "Unable to read image for OCR."]
            )
        }

        let request = makeRecognitionRequest(config: config)
        let handler = VNImageRequestHandler(cgImage: cgImage, options: [:])
        try handler.perform([request])
        let lines = (request.results ?? []).compactMap { $0.topCandidates(1).first?.string }
        return lines.joined(separator: "\n").trimmingCharacters(in: .whitespacesAndNewlines)
    }

    public static func recognizeText(
        atPath path: String,
        config: MacOSOCRConfig,
        completion: @escaping @MainActor (Result<String, Error>) -> Void
    ) {
        DispatchQueue.global(qos: .userInitiated).async {
            do {
                let text = try recognizeTextSync(atPath: path, config: config)
                Task { @MainActor in
                    completion(.success(text))
                }
            } catch {
                Task { @MainActor in
                    completion(.failure(error))
                }
            }
        }
    }

    /// Runs OCR sequentially across all image paths in a paste card and joins non-empty results
    /// with `\n` (matching Kotlin `ExtractTextMenuContributor.extractText`).
    public static func recognizeText(
        atPaths paths: [String],
        config: MacOSOCRConfig,
        completion: @escaping @MainActor (Result<String, Error>) -> Void
    ) {
        DispatchQueue.global(qos: .userInitiated).async {
            var parts: [String] = []
            var anySucceeded = false
            var firstError: Error?

            for path in paths {
                do {
                    let recognized = try recognizeTextSync(atPath: path, config: config)
                    anySucceeded = true
                    if !recognized.isEmpty {
                        parts.append(recognized)
                    }
                } catch {
                    if firstError == nil {
                        firstError = error
                    }
                }
            }

            if !anySucceeded, let firstError {
                Task { @MainActor in
                    completion(.failure(firstError))
                }
            } else {
                let combined = parts.joined(separator: "\n")
                Task { @MainActor in
                    completion(.success(combined))
                }
            }
        }
    }

    public static func recognizeText(
        atPath path: String,
        legacyOcrLanguage: String = "",
        defaults: UserDefaults = .standard,
        completion: @escaping @MainActor (Result<String, Error>) -> Void
    ) {
        let config = MacOSOCRPreferences.load(
            legacyOcrLanguage: legacyOcrLanguage,
            in: defaults
        )
        recognizeText(atPath: path, config: config, completion: completion)
    }

    public static func recognizeText(
        atPaths paths: [String],
        legacyOcrLanguage: String = "",
        defaults: UserDefaults = .standard,
        completion: @escaping @MainActor (Result<String, Error>) -> Void
    ) {
        let config = MacOSOCRPreferences.load(
            legacyOcrLanguage: legacyOcrLanguage,
            in: defaults
        )
        recognizeText(atPaths: paths, config: config, completion: completion)
    }
}

// MARK: - Card Drag & Drop Provider (Non-Blocking Full Content & Multi-File Support)

public enum CardDragProvider {
    /// Infers a concrete image UTType from the file extension (falling back to `.png`).
    public static func imageUTType(forPath path: String?) -> UTType {
        if let path {
            let ext = (path as NSString).pathExtension.lowercased()
            if !ext.isEmpty,
               let inferred = UTType(filenameExtension: ext),
               inferred.conforms(to: .image)
            {
                return inferred
            }
        }
        return .png
    }

    /// Resolves all existing file URLs from a full paste detail (or falls back to the card's primary path).
    public static func fileURLs(for card: PasteCardViewModel, detail: PasteDetailViewModel?) -> [URL] {
        if let detail, !detail.filePaths.isEmpty {
            let existing = detail.filePaths
                .filter { FileManager.default.fileExists(atPath: $0) }
                .map { URL(fileURLWithPath: $0) }
            if !existing.isEmpty {
                return existing
            }
        }
        if let fallback = card.primaryFilePath ?? card.thumbnailPath,
           FileManager.default.fileExists(atPath: fallback)
        {
            return [URL(fileURLWithPath: fallback)]
        }
        return []
    }

    /// Immediately returns an `NSItemProvider` without blocking the main thread; full non-truncated
    /// payloads are fetched asynchronously inside each representation loader via `loadDetailAsync`.
    public static func makeItemProvider(
        for card: PasteCardViewModel,
        loadDetailAsync: @escaping (@escaping @Sendable (PasteDetailViewModel?) -> Void) -> Void
    ) -> NSItemProvider {
        let provider = NSItemProvider()

        switch card.kind {
        case .image:
            // Register both the concrete image data UTType (e.g. public.png / public.jpeg)
            // and public.file-url asynchronously so drop targets requesting either image bytes
            // or a file reference receive the full image without blocking the main thread.
            let imageType = Self.imageUTType(forPath: card.thumbnailPath ?? card.primaryFilePath)
            provider.registerDataRepresentation(
                forTypeIdentifier: imageType.identifier,
                visibility: .all
            ) { completion in
                loadDetailAsync { detail in
                    let urls = fileURLs(for: card, detail: detail)
                    if let first = urls.first, let data = try? Data(contentsOf: first) {
                        completion(data, nil)
                    } else {
                        completion(nil, nil)
                    }
                }
                return nil
            }
            provider.registerDataRepresentation(
                forTypeIdentifier: UTType.fileURL.identifier,
                visibility: .all
            ) { completion in
                loadDetailAsync { detail in
                    let urls = fileURLs(for: card, detail: detail)
                    if let first = urls.first {
                        completion(first.dataRepresentation, nil)
                    } else {
                        completion(nil, nil)
                    }
                }
                return nil
            }
            return provider

        case .file:
            provider.registerDataRepresentation(
                forTypeIdentifier: UTType.fileURL.identifier,
                visibility: .all
            ) { completion in
                loadDetailAsync { detail in
                    let urls = fileURLs(for: card, detail: detail)
                    if let first = urls.first {
                        completion(first.dataRepresentation, nil)
                    } else {
                        completion(nil, nil)
                    }
                }
                return nil
            }
            return provider

        case .url:
            provider.registerDataRepresentation(
                forTypeIdentifier: UTType.url.identifier,
                visibility: .all
            ) { completion in
                loadDetailAsync { detail in
                    let raw = detail?.url ?? card.urlRaw ?? card.preview
                    completion(raw.data(using: .utf8), nil)
                }
                return nil
            }
            provider.registerDataRepresentation(
                forTypeIdentifier: UTType.utf8PlainText.identifier,
                visibility: .all
            ) { completion in
                loadDetailAsync { detail in
                    let raw = detail?.url ?? card.urlRaw ?? card.preview
                    completion(raw.data(using: .utf8), nil)
                }
                return nil
            }
            return provider

        case .color:
            let hex = card.colorArgb.map { ColorFormatting.hexString(fromArgb: $0) } ?? card.preview
            return NSItemProvider(object: hex as NSString)

        case .html:
            provider.registerDataRepresentation(
                forTypeIdentifier: UTType.html.identifier,
                visibility: .all
            ) { completion in
                loadDetailAsync { detail in
                    let html = detail?.html ?? detail?.fullText ?? card.preview
                    completion(html.data(using: .utf8), nil)
                }
                return nil
            }
            provider.registerDataRepresentation(
                forTypeIdentifier: UTType.utf8PlainText.identifier,
                visibility: .all
            ) { completion in
                loadDetailAsync { detail in
                    let fullText = detail?.fullText ?? card.preview
                    completion(fullText.data(using: .utf8), nil)
                }
                return nil
            }
            return provider

        case .rtf:
            provider.registerDataRepresentation(
                forTypeIdentifier: UTType.rtf.identifier,
                visibility: .all
            ) { completion in
                loadDetailAsync { detail in
                    let rtf = detail?.rtf ?? detail?.fullText ?? card.preview
                    completion(rtf.data(using: .utf8), nil)
                }
                return nil
            }
            provider.registerDataRepresentation(
                forTypeIdentifier: UTType.utf8PlainText.identifier,
                visibility: .all
            ) { completion in
                loadDetailAsync { detail in
                    let fullText = detail?.fullText ?? card.preview
                    completion(fullText.data(using: .utf8), nil)
                }
                return nil
            }
            return provider

        case .text, .unknown:
            provider.registerDataRepresentation(
                forTypeIdentifier: UTType.utf8PlainText.identifier,
                visibility: .all
            ) { completion in
                loadDetailAsync { detail in
                    let fullText = detail?.fullText ?? card.preview
                    completion(fullText.data(using: .utf8), nil)
                }
                return nil
            }
            return provider
        }
    }

    /// Creates native AppKit `NSDraggingItem` instances for all card kinds (including multi-file
    /// drags) without blocking the main thread on drag start. Full payloads are prefetched in the
    /// background at drag start and delivered via `NSPasteboardItemDataProvider` when dropped.
    ///
    /// When `dragImage` is provided (e.g., a rendered snapshot of the clipboard card view matching
    /// Kotlin `SidePasteItemView`), it is used as the drag ghost image positioned at `dragFrame`
    /// (defaulting to centered at `location`). For multi-file drags, the snapshot is attached to
    /// the primary item and secondary items carry no duplicate image so the ghost stays crisp.
    @MainActor
    public static func makeDraggingItems(
        for card: PasteCardViewModel,
        cachedMultiFileURLs: [URL],
        loadDetailAsync: @escaping (@escaping @Sendable (PasteDetailViewModel?) -> Void) -> Void,
        at location: NSPoint,
        detailTimeout: TimeInterval = 10.0,
        dragImage customDragImage: NSImage? = nil,
        dragFrame customDragFrame: NSRect? = nil
    ) -> [NSDraggingItem] {
        // Multi-file or multi-image: emit one NSDraggingItem per file URL.
        if (card.kind == .file || card.kind == .image), cachedMultiFileURLs.count > 1 {
            if let snapshot = customDragImage {
                let frame = customDragFrame ?? NSRect(
                    x: location.x - snapshot.size.width / 2,
                    y: location.y - snapshot.size.height / 2,
                    width: snapshot.size.width,
                    height: snapshot.size.height
                )
                return cachedMultiFileURLs.enumerated().map { idx, url in
                    let item = NSDraggingItem(pasteboardWriter: url as NSURL)
                    if idx == 0 {
                        item.setDraggingFrame(frame, contents: snapshot)
                    } else {
                        item.draggingFrame = frame
                        item.imageComponentsProvider = { [] }
                    }
                    return item
                }
            }
            let icon = NSWorkspace.shared.icon(forFile: cachedMultiFileURLs[0].path)
            icon.size = NSSize(width: 48, height: 48)
            return cachedMultiFileURLs.enumerated().map { idx, url in
                let item = NSDraggingItem(pasteboardWriter: url as NSURL)
                let frame = NSRect(
                    x: location.x - 24 + CGFloat(min(idx, 3) * 4),
                    y: location.y - 24 - CGFloat(min(idx, 3) * 4),
                    width: 48,
                    height: 48
                )
                item.setDraggingFrame(frame, contents: icon)
                return item
            }
        }

        let dragImage = customDragImage ?? dragPreviewImage(for: card)
        let frame = customDragFrame ?? NSRect(
            x: location.x - dragImage.size.width / 2,
            y: location.y - dragImage.size.height / 2,
            width: dragImage.size.width,
            height: dragImage.size.height
        )

        if card.kind == .file,
           let path = card.primaryFilePath,
           FileManager.default.fileExists(atPath: path)
        {
            let item = NSDraggingItem(pasteboardWriter: URL(fileURLWithPath: path) as NSURL)
            item.setDraggingFrame(frame, contents: dragImage)
            return [item]
        }

        let pasteboardItem = NSPasteboardItem()
        if card.kind == .color {
            let hex = card.colorArgb.map { ColorFormatting.hexString(fromArgb: $0) } ?? card.preview
            pasteboardItem.setString(hex, forType: .string)
        } else {
            let provider = LazyCardPasteboardProvider(
                card: card,
                loadDetailAsync: loadDetailAsync,
                detailTimeout: detailTimeout
            )
            let types = pasteboardTypes(for: card)
            pasteboardItem.setDataProvider(provider, forTypes: types)
            LazyCardPasteboardProvider.retain(provider)
        }

        let draggingItem = NSDraggingItem(pasteboardWriter: pasteboardItem)
        draggingItem.setDraggingFrame(frame, contents: dragImage)
        return [draggingItem]
    }

    private static func pasteboardTypes(for card: PasteCardViewModel) -> [NSPasteboard.PasteboardType] {
        switch card.kind {
        case .image:
            let imageType = NSPasteboard.PasteboardType(imageUTType(forPath: card.thumbnailPath ?? card.primaryFilePath).identifier)
            return [imageType, .fileURL]
        case .file:
            return [.fileURL]
        case .url:
            return [.URL, .string]
        case .html:
            return [.html, .string]
        case .rtf:
            return [.rtf, .string]
        case .color, .text, .unknown:
            return [.string]
        }
    }

    @MainActor
    private static func dragPreviewImage(for card: PasteCardViewModel) -> NSImage {
        if let path = card.thumbnailPath,
           let cached = ImageCache.shared.cachedImage(forPath: path, maxPixelSize: 512)
        {
            let copy = cached.copy() as? NSImage ?? cached
            copy.size = NSSize(width: 56, height: 56)
            return copy
        }
        if let path = card.primaryFilePath ?? card.thumbnailPath,
           FileManager.default.fileExists(atPath: path)
        {
            let icon = NSWorkspace.shared.icon(forFile: path)
            icon.size = NSSize(width: 48, height: 48)
            return icon
        }
        let symbolName = SearchWindowMetrics.symbolName(for: card.kind)
        if let symbol = NSImage(systemSymbolName: symbolName, accessibilityDescription: nil) {
            let config = NSImage.SymbolConfiguration(pointSize: 28, weight: .medium)
            let configured = symbol.withSymbolConfiguration(config) ?? symbol
            configured.size = NSSize(width: 40, height: 40)
            return configured
        }
        let fallback = NSImage(size: NSSize(width: 40, height: 40))
        return fallback
    }
}

/// Lazy AppKit `NSPasteboardItemDataProvider` that prefetches full card details asynchronously
/// when a drag begins and delivers them when the drop target requests data. If detail loading
/// times out, it leaves the pasteboard item empty rather than silently delivering a truncated
/// preview as full content.
private final class LazyCardPasteboardProvider: NSObject, NSPasteboardItemDataProvider {
    private static let retentionLock = NSLock()
    private static var activeProviders: [ObjectIdentifier: LazyCardPasteboardProvider] = [:]

    static func retain(_ provider: LazyCardPasteboardProvider) {
        retentionLock.lock()
        activeProviders[ObjectIdentifier(provider)] = provider
        retentionLock.unlock()
    }

    private static func release(_ provider: LazyCardPasteboardProvider) {
        retentionLock.lock()
        activeProviders.removeValue(forKey: ObjectIdentifier(provider))
        retentionLock.unlock()
    }

    private enum DetailLoadResult {
        case loaded(PasteDetailViewModel?)
        case timedOut
    }

    private final class PrefetchState: @unchecked Sendable {
        let condition = NSCondition()
        var isCompleted = false
        var detail: PasteDetailViewModel?
    }

    private let card: PasteCardViewModel
    private let detailTimeout: TimeInterval
    private let prefetchState = PrefetchState()

    init(
        card: PasteCardViewModel,
        loadDetailAsync: @escaping (@escaping @Sendable (PasteDetailViewModel?) -> Void) -> Void,
        detailTimeout: TimeInterval = 10.0
    ) {
        self.card = card
        self.detailTimeout = detailTimeout
        super.init()

        // Start prefetching immediately at drag start so the full payload is typically ready
        // before the user drops onto the target application.
        let state = prefetchState
        loadDetailAsync { detail in
            state.condition.lock()
            state.detail = detail
            state.isCompleted = true
            state.condition.broadcast()
            state.condition.unlock()
        }
    }

    private func awaitDetail() -> DetailLoadResult {
        let deadline = Date().addingTimeInterval(max(0, detailTimeout))
        prefetchState.condition.lock()
        defer { prefetchState.condition.unlock() }

        while !prefetchState.isCompleted {
            if !prefetchState.condition.wait(until: deadline) {
                return prefetchState.isCompleted ? .loaded(prefetchState.detail) : .timedOut
            }
        }
        return .loaded(prefetchState.detail)
    }

    func pasteboard(
        _ pasteboard: NSPasteboard?,
        item: NSPasteboardItem,
        provideDataForType type: NSPasteboard.PasteboardType
    ) {
        guard case let .loaded(detail) = awaitDetail() else {
            // Do not silently deliver truncated `card.preview` when full detail loading timed out.
            return
        }

        switch card.kind {
        case .image:
            let urls = CardDragProvider.fileURLs(for: card, detail: detail)
            if type == .fileURL {
                if let first = urls.first {
                    item.setString(first.absoluteString, forType: .fileURL)
                }
            } else if let first = urls.first, let data = try? Data(contentsOf: first) {
                item.setData(data, forType: type)
            }
        case .file:
            if type == .fileURL,
               let first = CardDragProvider.fileURLs(for: card, detail: detail).first
            {
                item.setString(first.absoluteString, forType: .fileURL)
            }
        case .url:
            if let raw = detail?.url ?? card.urlRaw {
                item.setString(raw, forType: type)
            }
        case .html:
            if type == .html {
                if let html = detail?.html ?? detail?.fullText {
                    item.setString(html, forType: .html)
                }
            } else if let text = detail?.fullText {
                item.setString(text, forType: .string)
            }
        case .rtf:
            if type == .rtf {
                if let rtf = detail?.rtf ?? detail?.fullText {
                    item.setString(rtf, forType: .rtf)
                }
            } else if let text = detail?.fullText {
                item.setString(text, forType: .string)
            }
        case .color:
            let hex = card.colorArgb.map { ColorFormatting.hexString(fromArgb: $0) } ?? card.preview
            item.setString(hex, forType: .string)
        case .text, .unknown:
            if let fullText = detail?.fullText {
                item.setString(fullText, forType: .string)
            }
        }
    }

    func pasteboardFinishedWithDataProvider(_ pasteboard: NSPasteboard) {
        Self.release(self)
    }
}

/// Non-publishing card-local reference box holding the laid-out `Text(displayTitle)` rect in
/// SwiftUI top-left card coordinates so `CardInteractionNSView` performs pixel-exact title click
/// and tooltip hit-testing without emitting `PreferenceKey` updates or mutating `@State`.
@MainActor
public final class CardTitleFrameBox {
    /// Title text frame in the card's SwiftUI top-left coordinate space (`.zero` when unavailable).
    public var swiftUIFrameInCard: CGRect = .zero

    public init() {}
}

/// Geometry parameters used by `CardInteractionNSView` to detect clicks and tooltips over the
/// card's title text lazily on pointer interaction without adding extra SwiftUI gesture views.
public struct CardTitleHitConfig: Equatable, Sendable {
    public let titleText: String
    public let titleHeight: CGFloat
    public let titleFontSize: CGFloat
    public let fontFamily: String?
    public let hasSubtitle: Bool
    public let isRightToLeft: Bool
    public let leadingPadding: CGFloat
    public let maxTitleWidthRatio: CGFloat

    public init(
        titleText: String,
        titleHeight: CGFloat,
        titleFontSize: CGFloat,
        fontFamily: String?,
        hasSubtitle: Bool,
        isRightToLeft: Bool,
        leadingPadding: CGFloat = 16,
        maxTitleWidthRatio: CGFloat = 0.55
    ) {
        self.titleText = titleText
        self.titleHeight = titleHeight
        self.titleFontSize = titleFontSize
        self.fontFamily = fontFamily
        self.hasSubtitle = hasSubtitle
        self.isRightToLeft = isRightToLeft
        self.leadingPadding = leadingPadding
        self.maxTitleWidthRatio = maxTitleWidthRatio
    }
}

/// Native AppKit interaction layer for `PasteCardRowView`: selects immediately on `mouseDown`
/// (matching Kotlin `SidePasteItemView`'s `onPress`), triggers double-click paste using AppKit's
/// native `NSEvent.clickCount == 2` paired with this view's first click, starts threshold
/// `NSDraggingSource` sessions for all single/multi-item card types, handles title-tap inline
/// rename, and builds the card's native `NSMenu` lazily on right-click (`menu(for:)`).
public struct CardInteractionOverlay: NSViewRepresentable {
    public let isSelected: Bool
    public let isEditingTitle: Bool
    public let titleHitConfig: CardTitleHitConfig?
    public let titleFrameBox: CardTitleFrameBox?
    public let onSelect: () -> Void
    public let onSelectWithShift: ((Bool) -> Void)?
    public let onDoubleTap: () -> Void
    public let onTitleTap: (() -> Void)?
    public let makeDraggingItems: (NSPoint) -> [NSDraggingItem]
    public let makeContextMenu: (() -> NSMenu?)?

    public init(
        isSelected: Bool,
        isEditingTitle: Bool,
        titleHitConfig: CardTitleHitConfig? = nil,
        titleFrameBox: CardTitleFrameBox? = nil,
        onSelect: @escaping () -> Void = {},
        onSelectWithShift: ((Bool) -> Void)? = nil,
        onDoubleTap: @escaping () -> Void,
        onTitleTap: (() -> Void)? = nil,
        makeDraggingItems: @escaping (NSPoint) -> [NSDraggingItem],
        makeContextMenu: (() -> NSMenu?)? = nil
    ) {
        self.isSelected = isSelected
        self.isEditingTitle = isEditingTitle
        self.titleHitConfig = titleHitConfig
        self.titleFrameBox = titleFrameBox
        self.onSelect = onSelect
        self.onSelectWithShift = onSelectWithShift
        self.onDoubleTap = onDoubleTap
        self.onTitleTap = onTitleTap
        self.makeDraggingItems = makeDraggingItems
        self.makeContextMenu = makeContextMenu
    }

    public func makeNSView(context: Context) -> CardInteractionNSView {
        let view = CardInteractionNSView()
        view.isEditingTitle = isEditingTitle
        view.titleHitConfig = titleHitConfig
        view.titleFrameBox = titleFrameBox
        view.onSelect = onSelect
        view.onSelectWithShift = onSelectWithShift
        view.onDoubleTap = onDoubleTap
        view.onTitleTap = onTitleTap
        view.makeDraggingItems = makeDraggingItems
        view.makeContextMenu = makeContextMenu
        return view
    }

    public func updateNSView(_ nsView: CardInteractionNSView, context: Context) {
        if !isSelected {
            nsView.resetDoubleClickState()
        }
        nsView.isEditingTitle = isEditingTitle
        nsView.titleHitConfig = titleHitConfig
        nsView.titleFrameBox = titleFrameBox
        nsView.onSelect = onSelect
        nsView.onSelectWithShift = onSelectWithShift
        nsView.onDoubleTap = onDoubleTap
        nsView.onTitleTap = onTitleTap
        nsView.makeDraggingItems = makeDraggingItems
        nsView.makeContextMenu = makeContextMenu
    }

    public static func dismantleNSView(_ nsView: CardInteractionNSView, coordinator: ()) {
        nsView.onSelect = nil
        nsView.onSelectWithShift = nil
        nsView.onDoubleTap = nil
        nsView.onTitleTap = nil
        nsView.makeDraggingItems = nil
        nsView.makeContextMenu = nil
        nsView.titleFrameBox = nil
    }
}

public final class CardInteractionNSView: NSView, NSDraggingSource, NSViewToolTipOwner {
    public var isEditingTitle: Bool = false {
        didSet {
            if isEditingTitle != oldValue {
                if isEditingTitle {
                    resetDoubleClickState()
                }
                updateTitleTooltipTagIfNeeded()
            }
        }
    }
    public var titleHitConfig: CardTitleHitConfig? {
        didSet {
            if titleHitConfig != oldValue {
                updateTitleTooltipTagIfNeeded()
            }
        }
    }
    public var titleFrameBox: CardTitleFrameBox?
    public var onSelect: (() -> Void)?
    public var onSelectWithShift: ((Bool) -> Void)?
    public var onDoubleTap: (() -> Void)?
    public var onTitleTap: (() -> Void)?
    public var makeDraggingItems: ((NSPoint) -> [NSDraggingItem])?
    public var makeContextMenu: (() -> NSMenu?)?

    private var mouseDownEvent: NSEvent?
    private var mouseDownPoint: NSPoint = .zero
    private var mouseDownInTitle = false
    private var didStartDrag = false
    private var titleToolTipTag: NSView.ToolTipTag?
    private var lastToolTipBounds: NSRect = .zero
    /// Timestamp of this view's most recent `clickCount == 1` `mouseDown` event. Pairing
    /// `clickCount == 2` against this `mouseDown` timestamp guarantees the first click landed on
    /// this card within AppKit's double-click window without being affected by `mouseUp` hold time.
    private var firstClickDownTimestamp: TimeInterval?
    private var pendingDoubleTap = false

    public override func acceptsFirstMouse(for event: NSEvent?) -> Bool {
        true
    }

    public override func setFrameSize(_ newSize: NSSize) {
        super.setFrameSize(newSize)
        updateTitleTooltipTagIfNeeded()
    }

    public func resetDoubleClickState() {
        firstClickDownTimestamp = nil
        pendingDoubleTap = false
    }

    public override func menu(for event: NSEvent) -> NSMenu? {
        makeContextMenu?() ?? super.menu(for: event)
    }

    public func view(
        _ view: NSView,
        stringForToolTip tag: NSView.ToolTipTag,
        point: NSPoint,
        userData data: UnsafeMutableRawPointer?
    ) -> String {
        guard !isEditingTitle,
              let config = titleHitConfig,
              !config.titleText.isEmpty,
              titleHitRect(for: config).contains(point)
        else {
            return ""
        }
        return config.titleText
    }

    private func updateTitleTooltipTagIfNeeded() {
        let shouldHaveTag = !isEditingTitle && titleHitConfig != nil && bounds.width > 0 && bounds.height > 0
        if !shouldHaveTag {
            if let existing = titleToolTipTag {
                removeToolTip(existing)
                titleToolTipTag = nil
                lastToolTipBounds = .zero
            }
            return
        }
        guard titleToolTipTag == nil || lastToolTipBounds != bounds else { return }
        if let existing = titleToolTipTag {
            removeToolTip(existing)
        }
        titleToolTipTag = addToolTip(bounds, owner: self, userData: nil)
        lastToolTipBounds = bounds
    }

    private func titleHitRect(for config: CardTitleHitConfig) -> NSRect {
        // Prefer the exact SwiftUI laid-out `Text(displayTitle)` rect in card-local coordinates
        // (converted from top-left SwiftUI space to AppKit bottom-left bounds) so long titles with
        // default or narrow source icons remain fully clickable and tooltip-active in both LTR & RTL.
        if let laidOut = titleFrameBox?.swiftUIFrameInCard,
           laidOut.width > 0,
           laidOut.height > 0,
           bounds.height > 0
        {
            let appKitRect = NSRect(
                x: laidOut.minX,
                y: bounds.height - laidOut.maxY,
                width: laidOut.width,
                height: laidOut.height
            )
            return appKitRect.intersection(bounds)
        }

        let headerHeight = min(bounds.height, max(1, config.titleHeight))
        let headerBottomY = bounds.height - headerHeight
        let font = CrossPasteFontResolver.nsFont(
            familyName: config.fontFamily,
            size: config.titleFontSize,
            weight: .medium
        )
        let measured = (config.titleText as NSString).size(withAttributes: [.font: font])
        let maxTextWidth = max(24, bounds.width * config.maxTitleWidthRatio)
        let hitWidth = min(maxTextWidth, max(24, ceil(measured.width) + 6))
        let lineHeight = max(ceil(measured.height) + 4, config.titleFontSize * 1.35)

        let titleMinY: CGFloat
        if config.hasSubtitle {
            // Two-line header VStack centered inside `headerHeight`: title sits in the upper band.
            titleMinY = max(headerBottomY, bounds.height - headerHeight * 0.56)
        } else {
            titleMinY = headerBottomY + max(0, (headerHeight - lineHeight) * 0.5)
        }
        let titleHeight = min(bounds.height - titleMinY, max(lineHeight, headerHeight * 0.48))

        let originX: CGFloat
        if config.isRightToLeft {
            originX = max(0, bounds.width - config.leadingPadding - hitWidth)
        } else {
            originX = config.leadingPadding
        }
        return NSRect(x: originX, y: titleMinY, width: hitWidth, height: titleHeight)
    }

    public override func mouseDown(with event: NSEvent) {
        mouseDownEvent = event
        mouseDownPoint = convert(event.locationInWindow, from: nil)
        didStartDrag = false
        mouseDownInTitle = !isEditingTitle
            && onTitleTap != nil
            && titleHitConfig.map { titleHitRect(for: $0).contains(mouseDownPoint) } == true

        // Read Shift directly off the press event (1:1 with Kotlin SidePasteItemView):
        // selects/toggles immediately on press with 0 ms latency and suppresses double-tap while Shift is held.
        let isShiftPressed = event.modifierFlags.contains(.shift)
        if let onSelectWithShift {
            onSelectWithShift(isShiftPressed)
        } else {
            onSelect?()
        }

        guard !isEditingTitle, !isShiftPressed else {
            mouseDownInTitle = false
            resetDoubleClickState()
            return
        }

        if mouseDownInTitle {
            // Clicking the title text starts inline title editing on mouseUp without pairing as a double-click paste.
            resetDoubleClickState()
            return
        }

        if event.clickCount == 1 {
            firstClickDownTimestamp = event.timestamp
            pendingDoubleTap = false
        } else if event.clickCount == 2 {
            if let firstDown = firstClickDownTimestamp,
               event.timestamp >= firstDown,
               event.timestamp - firstDown <= NSEvent.doubleClickInterval
            {
                pendingDoubleTap = true
            } else {
                pendingDoubleTap = false
            }
            firstClickDownTimestamp = nil
        } else {
            resetDoubleClickState()
        }
    }

    public override func mouseDragged(with event: NSEvent) {
        guard !didStartDrag, let startEvent = mouseDownEvent else {
            return
        }
        let current = convert(event.locationInWindow, from: nil)
        guard hypot(current.x - mouseDownPoint.x, current.y - mouseDownPoint.y) >= 5 else {
            return
        }

        let draggingItems = makeDraggingItems?(current) ?? []
        guard !draggingItems.isEmpty else {
            return
        }

        didStartDrag = true
        mouseDownInTitle = false
        resetDoubleClickState()
        beginDraggingSession(with: draggingItems, event: startEvent, source: self)
    }

    public override func mouseUp(with event: NSEvent) {
        let wasDragging = didStartDrag
        let upPoint = convert(event.locationInWindow, from: nil)
        let shouldEditTitle = mouseDownInTitle
            && !wasDragging
            && !isEditingTitle
            && !event.modifierFlags.contains(.shift)
            && titleHitConfig.map { titleHitRect(for: $0).contains(upPoint) } == true
        let shouldDoubleTap = pendingDoubleTap
            && !wasDragging
            && !shouldEditTitle
            && !isEditingTitle
            && !event.modifierFlags.contains(.shift)
            && bounds.contains(upPoint)

        mouseDownEvent = nil
        mouseDownInTitle = false
        didStartDrag = false
        pendingDoubleTap = false

        if shouldEditTitle {
            onTitleTap?()
        } else if shouldDoubleTap {
            onDoubleTap?()
        }
    }

    public func draggingSession(
        _ session: NSDraggingSession,
        sourceOperationMaskFor context: NSDraggingContext
    ) -> NSDragOperation {
        .copy
    }
}

/// AppKit dragging source overlay used for multi-file/multi-image card content areas so a single
/// drag gesture delivers every file `NSURL` as an individual `NSDraggingItem` without swallowing
/// single-click selection or double-click quick paste.
public struct MultiFileDragOverlay: NSViewRepresentable {
    public let resolveFileURLs: () -> [URL]
    public let onSelect: () -> Void
    public let onDoubleTap: () -> Void

    public init(
        resolveFileURLs: @escaping () -> [URL],
        onSelect: @escaping () -> Void,
        onDoubleTap: @escaping () -> Void
    ) {
        self.resolveFileURLs = resolveFileURLs
        self.onSelect = onSelect
        self.onDoubleTap = onDoubleTap
    }

    public func makeNSView(context: Context) -> MultiFileDragNSView {
        let view = MultiFileDragNSView()
        view.resolveFileURLs = resolveFileURLs
        view.onSelect = onSelect
        view.onDoubleTap = onDoubleTap
        return view
    }

    public func updateNSView(_ nsView: MultiFileDragNSView, context: Context) {
        nsView.resolveFileURLs = resolveFileURLs
        nsView.onSelect = onSelect
        nsView.onDoubleTap = onDoubleTap
    }
}

public final class MultiFileDragNSView: NSView, NSDraggingSource {
    public var resolveFileURLs: (() -> [URL])?
    public var onSelect: (() -> Void)?
    public var onDoubleTap: (() -> Void)?
    private var mouseDownEvent: NSEvent?
    private var mouseDownPoint: NSPoint = .zero
    private var didStartDrag = false

    public override func mouseDown(with event: NSEvent) {
        mouseDownEvent = event
        mouseDownPoint = convert(event.locationInWindow, from: nil)
        didStartDrag = false
    }

    public override func mouseDragged(with event: NSEvent) {
        guard !didStartDrag, let startEvent = mouseDownEvent else {
            return
        }
        let current = convert(event.locationInWindow, from: nil)
        let dx = current.x - mouseDownPoint.x
        let dy = current.y - mouseDownPoint.y
        guard hypot(dx, dy) >= 5 else {
            return
        }

        let urls = resolveFileURLs?() ?? []
        guard urls.count > 1 else {
            return
        }

        didStartDrag = true
        let icon = NSWorkspace.shared.icon(forFile: urls[0].path)
        icon.size = NSSize(width: 48, height: 48)
        let draggingItems: [NSDraggingItem] = urls.enumerated().map { idx, url in
            let item = NSDraggingItem(pasteboardWriter: url as NSURL)
            let frame = NSRect(
                x: current.x - 24 + CGFloat(min(idx, 3) * 4),
                y: current.y - 24 - CGFloat(min(idx, 3) * 4),
                width: 48,
                height: 48
            )
            item.setDraggingFrame(frame, contents: icon)
            return item
        }
        beginDraggingSession(with: draggingItems, event: startEvent, source: self)
    }

    public override func mouseUp(with event: NSEvent) {
        let wasDragging = didStartDrag
        mouseDownEvent = nil
        didStartDrag = false
        guard !wasDragging else { return }

        onSelect?()
        if event.clickCount >= 2 {
            onDoubleTap?()
        }
    }

    public func draggingSession(
        _ session: NSDraggingSession,
        sourceOperationMaskFor context: NSDraggingContext
    ) -> NSDragOperation {
        .copy
    }
}
