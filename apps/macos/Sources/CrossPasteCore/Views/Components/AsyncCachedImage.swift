import AppKit
import SwiftUI

/// Non-observable reference box pinning the resolved `NSImage` for a single visible image view
/// keyed by its exact decode/transform/crop key.
///
/// Visibility is tracked through explicit `.onAppear` / `.onDisappear` hooks on an outer concrete
/// container without mutating SwiftUI `@State`:
/// - While visible, the resolved bitmap stays pinned so shared-cache evictions never cause visible
///   cards to flicker or re-decode.
/// - Once off-screen, `markDisappeared()` clears the bitmap and prevents off-screen `LazyHStack`
///   re-evaluations from re-populating the box when the shared cache still happens to hold an entry.
final class VisibleImageBox {
    private enum Visibility {
        case initial
        case visible
        case disappeared
    }

    private var visibility: Visibility = .initial
    private var key: String?
    private var image: NSImage?

    var isVisible: Bool {
        visibility == .visible
    }

    var isDisappeared: Bool {
        visibility == .disappeared
    }

    func markVisible(image: NSImage?, forKey key: String?) {
        visibility = .visible
        if let image, let key {
            self.key = key
            self.image = image
        } else if self.key != key {
            self.key = nil
            self.image = nil
        }
    }

    func storeIfVisible(_ image: NSImage, forKey key: String) {
        guard visibility == .visible else { return }
        self.key = key
        self.image = image
    }

    func image(forKey key: String) -> NSImage? {
        guard visibility == .visible, self.key == key else { return nil }
        return image
    }

    /// Clears the retained bitmap while keeping the current visibility state intact (for example,
    /// when a visible view switches decode keys on panel resize).
    func clearImage() {
        key = nil
        image = nil
    }

    /// Marks the view off-screen and releases any retained bitmap immediately.
    func markDisappeared() {
        visibility = .disappeared
        key = nil
        image = nil
    }
}

/// SwiftUI view that renders a cached image or decodes it off the main thread via `ImageCache`,
/// distinguishing loading, loaded, and failed states so corrupt/missing images never spin forever.
public struct AsyncCachedImage<Placeholder: View, Failure: View>: View {
    public let path: String
    public let maxPixelSize: Int
    public let transform: SourceIconTransform
    public let fixedHeight: CGFloat?
    public let maxWidth: CGFloat?
    public let onImageResolved: ((NSImage) -> Void)?
    @ViewBuilder public let placeholder: () -> Placeholder
    @ViewBuilder public let failure: () -> Failure

    /// Cache-backed refresh token paired with a non-observable `VisibleImageBox` so visible cards
    /// survive shared-cache eviction without re-decoding and off-screen cards release bitmaps in
    /// `.onDisappear` with zero SwiftUI `@State` mutations.
    @State private var loadRevision: UInt64 = 0
    @State private var failedTaskKey: String?
    @State private var visibleImageBox = VisibleImageBox()

    public init(
        path: String,
        maxPixelSize: Int,
        transform: SourceIconTransform = .none,
        fixedHeight: CGFloat? = nil,
        maxWidth: CGFloat? = nil,
        onImageResolved: ((NSImage) -> Void)? = nil,
        @ViewBuilder placeholder: @escaping () -> Placeholder,
        @ViewBuilder failure: @escaping () -> Failure
    ) {
        self.path = path
        self.maxPixelSize = maxPixelSize
        self.transform = transform
        self.fixedHeight = fixedHeight
        self.maxWidth = maxWidth
        self.onImageResolved = onImageResolved
        self.placeholder = placeholder
        self.failure = failure
    }

    @ViewBuilder
    private func renderedImage(_ image: NSImage) -> some View {
        if let fixedHeight {
            let capWidth = maxWidth ?? .greatestFiniteMagnitude
            let displaySize = SourceIconCropper.sideCardDisplaySize(
                imageSize: image.size,
                titleHeight: fixedHeight,
                maxWidth: capWidth
            )
            Image(nsImage: image)
                .resizable()
                .interpolation(.high)
                .frame(width: displaySize.width, height: displaySize.height)
                .frame(width: displaySize.width, height: fixedHeight, alignment: .trailing)
        } else {
            Image(nsImage: image)
                .resizable()
                .interpolation(.high)
                .scaledToFit()
        }
    }

    public var body: some View {
        let _ = loadRevision
        let taskKey = "\(path)#\(maxPixelSize)#\(transform.rawValue)"
        let resolved = ImageCache.shared.cachedImage(
            forPath: path,
            maxPixelSize: maxPixelSize,
            transform: transform
        ) ?? visibleImageBox.image(forKey: taskKey)

        ZStack {
            if let resolved {
                let _ = {
                    if visibleImageBox.isVisible {
                        visibleImageBox.storeIfVisible(resolved, forKey: taskKey)
                        onImageResolved?(resolved)
                    }
                }()
                renderedImage(resolved)
            } else {
                let _ = visibleImageBox.clearImage()
                Group {
                    if failedTaskKey == taskKey {
                        failure()
                    } else {
                        placeholder()
                    }
                }
                .task(id: taskKey) {
                    guard !visibleImageBox.isDisappeared else { return }
                    if let cached = ImageCache.shared.cachedImage(forPath: path, maxPixelSize: maxPixelSize, transform: transform) {
                        visibleImageBox.storeIfVisible(cached, forKey: taskKey)
                        if visibleImageBox.isVisible {
                            onImageResolved?(cached)
                        }
                        loadRevision &+= 1
                        return
                    }
                    let expectedPath = path
                    let expectedSize = maxPixelSize
                    let expectedTransform = transform
                    let image = await ImageCache.shared.loadImage(
                        path: expectedPath,
                        maxPixelSize: expectedSize,
                        transform: expectedTransform
                    )
                    guard !Task.isCancelled,
                          !visibleImageBox.isDisappeared,
                          path == expectedPath,
                          maxPixelSize == expectedSize,
                          transform == expectedTransform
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
                maxPixelSize: maxPixelSize,
                transform: transform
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
