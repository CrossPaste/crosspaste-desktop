import AppKit
import CrossPasteFFI
import Foundation
import UniformTypeIdentifiers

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
    /// Allowed external URL schemes matching Windows `OpenTargetResolver` and Linux `portal_settings`.
    private static let allowedURLSchemes: Set<String> = [
        "http", "https", "mailto", "ftp",
    ]

    /// Image extensions previewable directly by default OS apps, matching Kotlin `FileUtils.canPreviewImage`.
    private static let previewableImageExtensions: Set<String> = [
        "png", "jpg", "jpeg", "gif", "webp", "bmp", "tif", "tiff", "heic", "heif", "ico", "svg", "avif",
    ]

    public static func canPreviewImage(path: String) -> Bool {
        let ext = (path as NSString).pathExtension.lowercased()
        return previewableImageExtensions.contains(ext)
    }

    public static func shouldOpenDirectly(path: String, isDirectory: Bool = false) -> Bool {
        guard !isDirectory else { return false }
        return canPreviewImage(path: path) || VideoThumbnailCache.isVideoFile(path: path)
    }

    /// Returns `true` when `path` exists as a non-regular filesystem entry (symbolic link,
    /// directory, socket, FIFO, or device) using `lstat` (`attributesOfItem(atPath:)`), which does
    /// not traverse symbolic links. Returns `false` if the entry does not exist on disk.
    public static func isNonRegularFile(atPath path: String) -> Bool {
        guard let fileType = (try? FileManager.default.attributesOfItem(atPath: path))?[.type] as? FileAttributeType else {
            return false
        }
        return fileType != .typeRegular
    }

    /// Returns `true` when `host` is a syntactically valid bare domain name (e.g. `crosspaste.com`)
    /// or IPv4 address, rejecting relative paths (`reports`, `.`, `..`, `.hidden`), version-like
    /// tokens (`v1.0`), and disallowed host characters.
    private static func isValidBareDomainHost(_ host: String) -> Bool {
        guard !host.isEmpty,
              host.count <= 253,
              !host.contains(":"),
              !host.contains("@"),
              !host.contains("\\")
        else {
            return false
        }
        let labels = host.split(separator: ".", omittingEmptySubsequences: false)
        guard labels.count >= 2 else { return false }

        if labels.count == 4,
           labels.allSatisfy({ label in
               !label.isEmpty
                   && label.unicodeScalars.allSatisfy({ $0.isASCII && CharacterSet.decimalDigits.contains($0) })
                   && UInt8(label) != nil
           })
        {
            return true
        }

        for label in labels {
            guard !label.isEmpty,
                  label.count <= 63,
                  !label.hasPrefix("-"),
                  !label.hasSuffix("-"),
                  label.allSatisfy({ $0.isLetter || $0.isNumber || $0 == "-" })
            else {
                return false
            }
        }

        guard let tld = labels.last else { return false }
        return tld.count >= 2 && tld.contains(where: { $0.isLetter })
    }

    /// Normalizes a raw URL string similarly to Kotlin `UrlUtils.normalizeUrl`, enforcing an
    /// explicit scheme whitelist (`http`, `https`, `mailto`, `ftp`) so clipboard URL cards can
    /// never invoke local apps (`file://`), network shares (`smb://`), or script handlers.
    /// Bare host/path strings are only accepted when the authority segment before the first
    /// `/`, `?`, or `#` is a valid domain/IPv4 host.
    public static func normalizedURL(from raw: String) -> URL? {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty,
              !trimmed.unicodeScalars.contains(where: {
                  CharacterSet.controlCharacters.contains($0) || CharacterSet.whitespacesAndNewlines.contains($0)
              })
        else {
            return nil
        }

        let authorityEnd = trimmed.firstIndex(where: { $0 == "/" || $0 == "?" || $0 == "#" }) ?? trimmed.endIndex
        let authoritySegment = String(trimmed[..<authorityEnd])

        if authoritySegment.contains(":") {
            guard let url = URL(string: trimmed),
                  let scheme = url.scheme?.lowercased(),
                  allowedURLSchemes.contains(scheme)
            else {
                return nil
            }
            if scheme == "mailto" {
                guard trimmed.count > "mailto:".count else { return nil }
                return url
            }
            guard let host = url.host, !host.isEmpty else {
                return nil
            }
            return url
        }

        guard isValidBareDomainHost(authoritySegment),
              let url = URL(string: "https://\(trimmed)"),
              let host = url.host,
              !host.isEmpty
        else {
            return nil
        }
        return url
    }

    /// Resolves the 1:1 Kotlin `DesktopUISupport.openPasteData` action for a paste card.
    public static func resolveOpenAction(
        for card: PasteCardViewModel,
        resolvedFilePaths: [String]? = nil,
        fileExists: (String) -> Bool = { FileManager.default.fileExists(atPath: $0) },
        isDirectory: (String) -> Bool = { path in
            var isDir: ObjCBool = false
            return FileManager.default.fileExists(atPath: path, isDirectory: &isDir) && isDir.boolValue
        },
        isNonRegularFile: (String) -> Bool = { PasteFileKindHelper.isNonRegularFile(atPath: $0) }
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
            if totalCount == 1 && !isDirectory(first) && !isNonRegularFile(first) && canPreviewImage(path: first) {
                return .openFileWithDefaultApp(path: first)
            }
            return .revealInFinder(path: first)
        case .file:
            let candidates = (resolvedFilePaths?.isEmpty == false ? resolvedFilePaths! : [card.primaryFilePath].compactMap { $0 })
            guard let first = candidates.first, fileExists(first) else {
                return .fileNotFound
            }
            let totalCount = max(candidates.count, Int(card.fileCount ?? 1))
            if totalCount == 1
                && !isNonRegularFile(first)
                && shouldOpenDirectly(path: first, isDirectory: isDirectory(first))
            {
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
