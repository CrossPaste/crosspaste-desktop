import AppKit
import CrossPasteFFI
import ObjectiveC
import SwiftUI

/// Single-line AppKit text field for inline card title editing with automatic focus, select-all,
/// Enter/focus-loss commit, and Escape cancellation, matching Kotlin `SidePasteTitleView.kt`.
struct InlineTitleTextField: NSViewRepresentable {
    @Binding var text: String
    let textColor: NSColor
    let fontSize: CGFloat
    let onCommit: () -> Void
    let onCancel: () -> Void

    @Environment(\.crossPasteFontFamily) private var fontFamily

    func makeCoordinator() -> Coordinator {
        Coordinator(parent: self)
    }

    func makeNSView(context: Context) -> NSTextField {
        let field = NSTextField()
        field.isBordered = false
        field.isBezeled = false
        field.drawsBackground = false
        field.focusRingType = .none
        field.font = CrossPasteFontResolver.nsFont(familyName: fontFamily, size: fontSize, weight: .medium)
        field.textColor = textColor
        field.usesSingleLineMode = true
        field.lineBreakMode = .byTruncatingTail
        field.delegate = context.coordinator
        field.stringValue = text
        return field
    }

    func updateNSView(_ nsView: NSTextField, context: Context) {
        context.coordinator.parent = self
        nsView.textColor = textColor
        let desiredFont = CrossPasteFontResolver.nsFont(familyName: fontFamily, size: fontSize, weight: .medium)
        if nsView.font != desiredFont {
            nsView.font = desiredFont
        }
        if !context.coordinator.didAutoFocus {
            context.coordinator.didAutoFocus = true
            DispatchQueue.main.async {
                guard let window = nsView.window else { return }
                window.makeFirstResponder(nsView)
                if let editor = nsView.currentEditor() {
                    editor.selectAll(nil)
                }
            }
        }
    }

    final class Coordinator: NSObject, NSTextFieldDelegate {
        var parent: InlineTitleTextField
        var didAutoFocus = false
        private var finished = false

        init(parent: InlineTitleTextField) {
            self.parent = parent
        }

        func controlTextDidChange(_ obj: Notification) {
            guard let field = obj.object as? NSTextField else { return }
            parent.text = field.stringValue
        }

        func controlTextDidEndEditing(_ obj: Notification) {
            guard !finished else { return }
            finished = true
            parent.onCommit()
        }

        func control(
            _ control: NSControl,
            textView: NSTextView,
            doCommandBy commandSelector: Selector
        ) -> Bool {
            if textView.hasMarkedText() {
                return false
            }
            if commandSelector == #selector(NSResponder.insertNewline(_:))
                || commandSelector == #selector(NSResponder.insertLineBreak(_:))
            {
                guard !finished else { return true }
                finished = true
                parent.onCommit()
                return true
            }
            if commandSelector == #selector(NSResponder.cancelOperation(_:)) {
                guard !finished else { return true }
                finished = true
                parent.onCancel()
                return true
            }
            return false
        }
    }
}

/// Non-observable reference box storing the last resolved thumbnail image for a card path so drag
/// snapshot rendering reuses the currently visible image even if `ImageCache`'s `NSCache` evicts it.
final class SnapshotImageBox {
    private var path: String?
    private var image: NSImage?

    func store(_ image: NSImage, forPath path: String) {
        self.path = path
        self.image = image
    }

    func image(forPath path: String?) -> NSImage? {
        guard let path, self.path == path else { return nil }
        return image
    }

    func clear() {
        path = nil
        image = nil
    }
}

/// Non-observable tracker preventing duplicate in-flight or completed `getPasteDetail` requests
/// when unrelated card task inputs (such as theme or search window preview height) change, while
/// allowing empty/partial multi-file preloads to retry on a subsequent appearance.
final class CardDetailRequestTracker {
    var isOnScreen: Bool = false
    var lastMultiFileDragKey: String?
    var inFlightMultiFileDragKey: String?
    var reappearedDuringInFlight: Bool = false
    var isMultiFileDragComplete: Bool = false
    var lastLargeRtfKey: String?
    private var activeLoadTokens: [ImageLoadToken] = []

    func track(_ token: ImageLoadToken?) {
        if let token {
            activeLoadTokens.append(token)
        }
    }

    func cancelActiveLoadTokens() {
        guard !activeLoadTokens.isEmpty else { return }
        let tokens = activeLoadTokens
        activeLoadTokens.removeAll(keepingCapacity: false)
        for token in tokens {
            token.cancel()
        }
    }
}

/// Pure layout/color helpers for Kotlin `PasteProgressbar.kt` + `PreSidePreviewView.kt`.
public enum PasteProgressBarMetrics {
    /// Exact Kotlin `Color(0xFFC3FF93)` filled progress bar tint.
    public static let filledColorArgb: UInt32 = 0xFFC3_FF93
    public static let filledColor: Color = Color(argb: filledColorArgb)
    /// Bottom skeleton body corner radius (`AppUISize.mediumRoundedCornerShape` = `16 pt`).
    public static let skeletonBodyCornerRadius: CGFloat = CrossPasteUISize.medium
    /// Bottom skeleton body outer inset (`AppUISize.medium` = `16 pt`).
    public static let skeletonBodyPadding: CGFloat = CrossPasteUISize.medium

    /// Clamps raw progress values into `0.0...1.0`, mapping non-finite values to `0.0`.
    public static func clampedFraction(_ raw: Float) -> Float {
        guard raw.isFinite else { return 0.0 }
        return min(max(raw, 0.0), 1.0)
    }
}

/// 1:1 native SwiftUI port of Kotlin `PasteProgressbar.kt`: horizontal split fill inside the
/// top header bar (`#FFC3FF93` filled leading region + `theme.background` remaining region).
public struct PasteProgressBarView: View {
    public let progress: Float
    public let forDragSnapshot: Bool

    @Environment(\.crossPasteTheme) private var theme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    public init(progress: Float, forDragSnapshot: Bool = false) {
        self.progress = progress
        self.forDragSnapshot = forDragSnapshot
    }

    public var body: some View {
        let fraction = CGFloat(PasteProgressBarMetrics.clampedFraction(progress))
        GeometryReader { geo in
            let filledWidth = max(0, min(geo.size.width, geo.size.width * fraction))
            HStack(spacing: 0) {
                if filledWidth > 0 {
                    Rectangle()
                        .fill(PasteProgressBarMetrics.filledColor)
                        .frame(width: filledWidth, height: geo.size.height)
                }
                if filledWidth < geo.size.width {
                    Rectangle()
                        .fill(theme.background)
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                }
            }
            .animation(
                (forDragSnapshot || reduceMotion) ? nil : .linear(duration: 0.12),
                value: fraction
            )
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("Sync progress")
        .accessibilityValue("\(Int((PasteProgressBarMetrics.clampedFraction(progress) * 100).rounded()))%")
    }
}

/// Subtle animated shimmer sweep matching `com.valentinilk.shimmer.shimmer()` on `PreSidePreviewView`.
/// Automatically disables animation when Reduce Motion is enabled or rendering a static drag snapshot.
struct CardShimmerModifier: ViewModifier {
    let isActive: Bool
    @State private var phase: CGFloat = -1.0

    func body(content: Content) -> some View {
        content
            .overlay {
                if isActive {
                    GeometryReader { geo in
                        let bandWidth = max(geo.size.width * 0.7, 64)
                        LinearGradient(
                            stops: [
                                .init(color: .clear, location: 0.0),
                                .init(color: Color.white.opacity(0.28), location: 0.5),
                                .init(color: .clear, location: 1.0),
                            ],
                            startPoint: .topLeading,
                            endPoint: .bottomTrailing
                        )
                        .frame(width: bandWidth, height: geo.size.height * 1.4)
                        .offset(x: phase * (geo.size.width + bandWidth) - bandWidth * 0.5)
                        .frame(width: geo.size.width, height: geo.size.height, alignment: .leading)
                    }
                    .allowsHitTesting(false)
                    .onAppear {
                        phase = -1.0
                        withAnimation(.linear(duration: 1.15).repeatForever(autoreverses: false)) {
                            phase = 1.25
                        }
                    }
                }
            }
            .clipped()
    }
}

/// 1:1 native SwiftUI port of Kotlin `PreSidePreviewView.kt`: full-card `LOADING` skeleton with
/// a `60 pt` (scaled `metrics.cardTitleHeight`) top header bar showing either `PasteProgressBarView`
/// (when live sync progress is active) or a shimmer header block, plus a `16 pt`-inset rounded
/// skeleton body block below.
public struct PreSidePreviewView: View {
    public let metrics: SearchWindowMetrics
    public let progress: Float?
    public let forDragSnapshot: Bool

    @Environment(\.crossPasteTheme) private var theme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    public init(
        metrics: SearchWindowMetrics,
        progress: Float? = nil,
        forDragSnapshot: Bool = false
    ) {
        self.metrics = metrics
        self.progress = progress
        self.forDragSnapshot = forDragSnapshot
    }

    public var body: some View {
        VStack(spacing: 0) {
            ZStack {
                Rectangle()
                    .fill(theme.pasteShimmerColor)

                if let progress {
                    PasteProgressBarView(progress: progress, forDragSnapshot: forDragSnapshot)
                }
            }
            .frame(maxWidth: .infinity)
            .frame(height: metrics.cardTitleHeight)

            RoundedRectangle(
                cornerRadius: PasteProgressBarMetrics.skeletonBodyCornerRadius,
                style: .continuous
            )
            .fill(theme.pasteShimmerColor)
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .padding(PasteProgressBarMetrics.skeletonBodyPadding)
        }
        .frame(width: metrics.cardSize, height: metrics.cardSize)
        .background(theme.pasteBackground)
        .modifier(CardShimmerModifier(isActive: !forDragSnapshot && !reduceMotion))
    }
}

/// Lightweight hover chrome wrapper that isolates `@State isHovered` from `PasteCardRowView` so
/// cards sliding under a stationary pointer during horizontal scrolling never re-evaluate card
/// title/content subtrees.
struct CardHoverChromeShell<Content: View>: View {
    let cardSize: CGFloat
    let isSelected: Bool
    let pasteBackground: Color
    let importantColor: Color
    let outlineColor: Color
    let lightBorderColor: Color
    let content: Content

    @State private var isHovered: Bool = false

    init(
        cardSize: CGFloat,
        isSelected: Bool,
        pasteBackground: Color,
        importantColor: Color,
        outlineColor: Color,
        lightBorderColor: Color,
        @ViewBuilder content: () -> Content
    ) {
        self.cardSize = cardSize
        self.isSelected = isSelected
        self.pasteBackground = pasteBackground
        self.importantColor = importantColor
        self.outlineColor = outlineColor
        self.lightBorderColor = lightBorderColor
        self.content = content()
    }

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: SearchWindowMetrics.cardCornerRadius, style: .continuous)
        ZStack {
            shape
                .fill(pasteBackground)
                .shadow(color: .black.opacity(isHovered ? 0.18 : 0.08), radius: isHovered ? 4 : 1.5, y: 1)

            content

            shape
                .strokeBorder(
                    isSelected ? importantColor : (isHovered ? outlineColor.opacity(0.24) : lightBorderColor),
                    lineWidth: isSelected ? SearchWindowMetrics.selectionBorderWidth : 0.5
                )
                .allowsHitTesting(false)
        }
        .frame(width: cardSize, height: cardSize)
        .contentShape(shape)
        .onHover { hovering in
            if isHovered != hovering {
                isHovered = hovering
            }
        }
    }
}

/// AppKit action target and `Tags` submenu delegate for lazily-built `PasteCardRowView` context menus.
@MainActor
final class PasteCardNativeMenuController: NSObject, NSMenuDelegate {
    private static var menuAssociationKey: UInt8 = 0

    private let actionsByItemId: [ObjectIdentifier: () -> Void]
    private var dynamicActionsByItemId: [ObjectIdentifier: () -> Void] = [:]
    private weak var tagsMenu: NSMenu?
    private let tagsProvider: () -> [PasteTagViewModel]
    private let pasteTagsStateProvider: () -> PasteTagsLoadState
    private let localeStore: LocaleStore
    private let onToggleTag: (Int64) -> Void
    private let onRetryLoadTags: () -> Void
    private let onRequestLoadTags: (() -> Void)?
    private let onObservePasteTagsChange: ((@escaping @MainActor (PasteTagsLoadState) -> Void) -> (() -> Void))?
    private var cancelTagsObservation: (() -> Void)?

    init(
        actionsByItemId: [ObjectIdentifier: () -> Void],
        tagsMenu: NSMenu?,
        tagsProvider: @escaping () -> [PasteTagViewModel],
        pasteTagsStateProvider: @escaping () -> PasteTagsLoadState,
        localeStore: LocaleStore,
        onToggleTag: @escaping (Int64) -> Void,
        onRetryLoadTags: @escaping () -> Void,
        onRequestLoadTags: (() -> Void)?,
        onObservePasteTagsChange: ((@escaping @MainActor (PasteTagsLoadState) -> Void) -> (() -> Void))?
    ) {
        self.actionsByItemId = actionsByItemId
        self.tagsMenu = tagsMenu
        self.tagsProvider = tagsProvider
        self.pasteTagsStateProvider = pasteTagsStateProvider
        self.localeStore = localeStore
        self.onToggleTag = onToggleTag
        self.onRetryLoadTags = onRetryLoadTags
        self.onRequestLoadTags = onRequestLoadTags
        self.onObservePasteTagsChange = onObservePasteTagsChange
        super.init()
    }

    deinit {
        cancelTagsObservation?()
    }

    /// Associates this controller with `menu` so it lives exactly as long as the `NSMenu` with zero
    /// reference cycles (even if `menu(for:)` is inspected without opening the menu).
    func attach(to menu: NSMenu) {
        menu.delegate = self
        objc_setAssociatedObject(menu, &Self.menuAssociationKey, self, .OBJC_ASSOCIATION_RETAIN_NONATOMIC)
    }

    @objc func handleAction(_ sender: NSMenuItem) {
        let key = ObjectIdentifier(sender)
        if let action = actionsByItemId[key] ?? dynamicActionsByItemId[key] {
            action()
        }
    }

    func menuNeedsUpdate(_ menu: NSMenu) {
        guard menu === tagsMenu else { return }
        rebuildTagsSubmenu(menu)
    }

    func menuWillOpen(_ menu: NSMenu) {
        guard menu === tagsMenu else { return }
        if case .loading = pasteTagsStateProvider() {
            onRequestLoadTags?()
            if cancelTagsObservation == nil, let onObservePasteTagsChange {
                cancelTagsObservation = onObservePasteTagsChange { [weak self, weak menu] _ in
                    guard let self, let menu else { return }
                    self.rebuildTagsSubmenu(menu)
                }
            }
        }
    }

    func menuDidClose(_ menu: NSMenu) {
        cancelTagsObservation?()
        cancelTagsObservation = nil
    }

    func rebuildTagsSubmenu(_ menu: NSMenu) {
        menu.removeAllItems()
        dynamicActionsByItemId.removeAll(keepingCapacity: true)

        let tags = tagsProvider()
        guard !tags.isEmpty else {
            let emptyItem = NSMenuItem(title: localeStore.t("no_tags"), action: nil, keyEquivalent: "")
            emptyItem.isEnabled = false
            menu.addItem(emptyItem)
            return
        }

        switch pasteTagsStateProvider() {
        case .loading:
            let loadingItem = NSMenuItem(title: localeStore.t("loading"), action: nil, keyEquivalent: "")
            loadingItem.isEnabled = false
            menu.addItem(loadingItem)
            for tag in tags {
                let item = makeTagMenuItem(tag: tag, isChecked: false, isEnabled: false)
                menu.addItem(item)
            }
        case .failed:
            let retryItem = NSMenuItem(
                title: localeStore.t("retry"),
                action: #selector(handleAction(_:)),
                keyEquivalent: ""
            )
            retryItem.target = self
            dynamicActionsByItemId[ObjectIdentifier(retryItem)] = onRetryLoadTags
            menu.addItem(retryItem)
            menu.addItem(.separator())
            for tag in tags {
                let item = makeTagMenuItem(tag: tag, isChecked: false, isEnabled: false)
                menu.addItem(item)
            }
        case let .loaded(linkedTagIds):
            for tag in tags {
                let item = makeTagMenuItem(
                    tag: tag,
                    isChecked: linkedTagIds.contains(tag.id),
                    isEnabled: true
                )
                dynamicActionsByItemId[ObjectIdentifier(item)] = { [onToggleTag] in
                    onToggleTag(tag.id)
                }
                menu.addItem(item)
            }
        }
    }

    private func makeTagMenuItem(
        tag: PasteTagViewModel,
        isChecked: Bool,
        isEnabled: Bool
    ) -> NSMenuItem {
        let item = NSMenuItem(
            title: tag.name,
            action: isEnabled ? #selector(handleAction(_:)) : nil,
            keyEquivalent: ""
        )
        item.target = isEnabled ? self : nil
        item.isEnabled = isEnabled
        item.state = isChecked ? .on : .off
        item.image = PasteCardRowView.tagMenuDotImage(forTagColor: tag.color)
        return item
    }
}


/// Single async-cached native file icon layer that renders immediately from `FileIconCache` on hit
/// or displays a zero-I/O extension placeholder while resolving the exact file icon off the main thread.
struct AsyncNativeFileIconImage: View {
    let path: String?
    let size: CGFloat
    let forDragSnapshot: Bool

    @State private var loadRevision: UInt64 = 0
    @State private var visibleIconBox = VisibleImageBox()

    var body: some View {
        let _ = loadRevision
        let taskKey = "\(path ?? "")#\(Int(size.rounded()))"
        ZStack {
            if forDragSnapshot {
                render(FileIconCache.shared.icon(forPath: path, pointSize: size))
            } else if let resolved = FileIconCache.shared.cachedIcon(forPath: path, pointSize: size)
                ?? visibleIconBox.image(forKey: taskKey)
            {
                let _ = visibleIconBox.storeIfVisible(resolved, forKey: taskKey)
                render(resolved)
            } else {
                let _ = visibleIconBox.clearImage()
                render(FileIconCache.shared.placeholderIcon(forPath: path, pointSize: size))
                    .task(id: taskKey) {
                        guard !visibleIconBox.isDisappeared else { return }
                        if let cached = FileIconCache.shared.cachedIcon(forPath: path, pointSize: size) {
                            visibleIconBox.storeIfVisible(cached, forKey: taskKey)
                            loadRevision &+= 1
                            return
                        }
                        let expectedPath = path
                        let expectedSize = size
                        if let icon = await FileIconCache.shared.loadIcon(forPath: expectedPath, pointSize: expectedSize),
                           !Task.isCancelled,
                           !visibleIconBox.isDisappeared,
                           path == expectedPath,
                           Int(size.rounded()) == Int(expectedSize.rounded())
                        {
                            visibleIconBox.storeIfVisible(icon, forKey: taskKey)
                            loadRevision &+= 1
                        }
                    }
            }
        }
        .onAppear {
            guard !forDragSnapshot else { return }
            let cached = FileIconCache.shared.cachedIcon(forPath: path, pointSize: size)
            visibleIconBox.markVisible(image: cached, forKey: taskKey)
        }
        .onDisappear {
            visibleIconBox.markDisappeared()
        }
    }

    private func render(_ icon: NSImage) -> some View {
        Image(nsImage: icon)
            .resizable()
            .interpolation(.high)
            .scaledToFit()
            .frame(width: size, height: size)
    }
}

/// Stacked macOS native file/folder/extension icons matching Kotlin `MultiFileIcon` geometry
/// (`maxVisibleFiles = 3`, `scaleStep = 0.07`, `offsetStepPercent = 0.09`, `+2°` per rear layer,
/// and center compensation) while rendering authentic `NSWorkspace` file icons.
struct NativeMultiFileIconView: View {
    let filePaths: [String]
    let fileCount: Int
    let size: CGFloat
    var forDragSnapshot: Bool = false

    private let maxVisibleFiles = 3
    private let scaleStep: CGFloat = 0.07
    private let offsetStepPercent: CGFloat = 0.09

    var body: some View {
        let total = max(filePaths.count, max(fileCount, 1))
        let visibleCount = min(total, maxVisibleFiles)
        let totalOffset = size * offsetStepPercent * CGFloat(max(visibleCount - 1, 0))

        ZStack {
            ForEach((0 ..< visibleCount).reversed(), id: \.self) { layerIndex in
                let isTop = layerIndex == 0
                let scale = 1.0 - CGFloat(layerIndex) * scaleStep
                let offsetX = size * offsetStepPercent * CGFloat(layerIndex)
                let offsetY = -(size * offsetStepPercent * CGFloat(layerIndex))
                let path = layerIndex < filePaths.count ? filePaths[layerIndex] : filePaths.first

                AsyncNativeFileIconImage(
                    path: path,
                    size: size,
                    forDragSnapshot: forDragSnapshot
                )
                    .scaleEffect(scale)
                    .rotationEffect(.degrees(isTop ? 0 : Double(layerIndex) * 2.0))
                    .shadow(
                        color: Color.black.opacity(isTop ? 0.22 : 0.10),
                        radius: isTop ? 4 : 2,
                        x: 0,
                        y: isTop ? 2 : 1
                    )
                    .offset(x: offsetX, y: offsetY)
                    .zIndex(Double(-layerIndex))
            }
        }
        .offset(x: -(totalOffset / 2), y: totalOffset / 2)
        .frame(width: size, height: size)
    }
}
