import AppKit
import SwiftUI

/// Pure geometry math for the trailing overlay vertical scrollbar used in the Main Window.
public struct VerticalScrollbarMetrics: Equatable, Sendable {
    public static let thickness: CGFloat = 6
    public static let cornerRadius: CGFloat = 3
    public static let minThumbHeight: CGFloat = 24
    public static let hitAreaWidth: CGFloat = 12
    public static let trailingInset: CGFloat = 3
    public static let verticalInset: CGFloat = 4

    public let isScrollable: Bool
    public let maxScrollOffset: CGFloat
    public let thumbHeight: CGFloat
    public let thumbOffsetY: CGFloat

    public init(
        contentOffsetY: CGFloat,
        viewportHeight: CGFloat,
        contentHeight: CGFloat,
        trackHeight: CGFloat,
        minThumbHeight: CGFloat = VerticalScrollbarMetrics.minThumbHeight
    ) {
        let maxOffset = max(0, contentHeight - viewportHeight)
        self.maxScrollOffset = maxOffset

        guard maxOffset > 1, contentHeight > 0, viewportHeight > 0, trackHeight > 0 else {
            self.isScrollable = false
            self.thumbHeight = 0
            self.thumbOffsetY = 0
            return
        }

        self.isScrollable = true
        let proportionalHeight = trackHeight * (viewportHeight / contentHeight)
        let clampedThumbHeight = min(trackHeight, max(minThumbHeight, proportionalHeight))
        self.thumbHeight = clampedThumbHeight

        let progress = min(max(contentOffsetY / maxOffset, 0), 1)
        self.thumbOffsetY = (trackHeight - clampedThumbHeight) * progress
    }

    /// Maps a thumb top position on the track back to a content scroll offset.
    public static func contentOffsetY(
        forThumbOffsetY thumbOffsetY: CGFloat,
        thumbHeight: CGFloat,
        trackHeight: CGFloat,
        maxScrollOffset: CGFloat
    ) -> CGFloat {
        let maxThumbOffset = max(0, trackHeight - thumbHeight)
        guard maxThumbOffset > 0, maxScrollOffset > 0 else { return 0 }
        let progress = min(max(thumbOffsetY / maxThumbOffset, 0), 1)
        return progress * maxScrollOffset
    }
}

/// Tracks vertical scroll position for Main Window pages and manages the auto-hide lifecycle so the
/// scrollbar stays hidden at rest even when content overflows, and only appears while scrolling.
@MainActor
public final class VerticalScrollController: ObservableObject {
    @Published public private(set) var contentOffsetY: CGFloat = 0
    @Published public private(set) var viewportHeight: CGFloat = 0
    @Published public private(set) var contentHeight: CGFloat = 0
    @Published public private(set) var isScrollbarVisible: Bool = false
    @Published public private(set) var isHovered: Bool = false
    @Published public private(set) var isDragging: Bool = false

    public var hideDelayNanoseconds: UInt64

    private weak var scrollView: NSScrollView?
    private var hideTask: Task<Void, Never>?
    private var hasReceivedInitialMetrics: Bool = false

    public init(hideDelayNanoseconds: UInt64 = 1_000_000_000) {
        self.hideDelayNanoseconds = hideDelayNanoseconds
    }

    deinit {
        hideTask?.cancel()
    }

    public var isScrollable: Bool {
        contentHeight > viewportHeight + 1 && viewportHeight > 0
    }

    public func attach(scrollView: NSScrollView) {
        let isNewScrollView = self.scrollView !== scrollView
        self.scrollView = scrollView
        scrollView.hasVerticalScroller = false
        scrollView.hasHorizontalScroller = false
        if isNewScrollView {
            resetVisibility()
        }
        syncFromScrollView()
    }

    public func syncFromScrollView() {
        guard let scrollView, let documentView = scrollView.documentView else { return }
        let clipBounds = scrollView.contentView.bounds
        let docHeight = documentView.bounds.height
        let maxOffset = max(0, docHeight - clipBounds.height)
        let isFlipped = documentView.isFlipped || scrollView.contentView.isFlipped
        let offsetY = isFlipped ? max(0, clipBounds.origin.y) : max(0, maxOffset - clipBounds.origin.y)
        updateMetrics(
            contentOffsetY: offsetY,
            viewportHeight: clipBounds.height,
            contentHeight: docHeight
        )
    }

    public func updateMetrics(
        contentOffsetY: CGFloat,
        viewportHeight: CGFloat,
        contentHeight: CGFloat
    ) {
        let clampedOffset = max(0, contentOffsetY)
        let offsetChanged = hasReceivedInitialMetrics && abs(clampedOffset - self.contentOffsetY) > 0.5

        if abs(self.contentOffsetY - clampedOffset) > 0.25 {
            self.contentOffsetY = clampedOffset
        }
        if abs(self.viewportHeight - viewportHeight) > 0.25 {
            self.viewportHeight = viewportHeight
        }
        if abs(self.contentHeight - contentHeight) > 0.25 {
            self.contentHeight = contentHeight
        }

        if !hasReceivedInitialMetrics && viewportHeight > 0 {
            hasReceivedInitialMetrics = true
        }

        guard isScrollable else {
            hideTask?.cancel()
            hideTask = nil
            if isScrollbarVisible {
                isScrollbarVisible = false
            }
            return
        }

        if offsetChanged {
            revealTemporarily()
        }
    }

    public func handleLiveScroll() {
        syncFromScrollView()
        if isScrollable {
            revealTemporarily()
        }
    }

    public func setHovered(_ hovered: Bool) {
        isHovered = hovered
        guard isScrollable else {
            isScrollbarVisible = false
            return
        }
        if hovered {
            // Keep an already-visible scrollbar awake while hovered, but do not reveal at rest.
            if isScrollbarVisible || isDragging {
                hideTask?.cancel()
                hideTask = nil
            }
        } else if !isDragging && isScrollbarVisible {
            scheduleHide()
        }
    }

    public func setDragging(_ dragging: Bool) {
        isDragging = dragging
        guard isScrollable else {
            isScrollbarVisible = false
            return
        }
        if dragging {
            hideTask?.cancel()
            hideTask = nil
            isScrollbarVisible = true
        } else if !isHovered {
            scheduleHide()
        }
    }

    public func scrollTo(offsetY: CGFloat) {
        guard let scrollView, let documentView = scrollView.documentView else { return }
        let clipView = scrollView.contentView
        let maxOffset = max(0, documentView.bounds.height - clipView.bounds.height)
        let clampedOffset = min(max(0, offsetY), maxOffset)
        let isFlipped = documentView.isFlipped || clipView.isFlipped
        let targetOriginY = isFlipped ? clampedOffset : (maxOffset - clampedOffset)
        clipView.scroll(to: NSPoint(x: clipView.bounds.origin.x, y: targetOriginY))
        scrollView.reflectScrolledClipView(clipView)
        syncFromScrollView()
    }

    public func scrollByAccessibilityStep(increment: Bool) {
        guard isScrollable else { return }
        let step = max(1, viewportHeight * 0.8)
        let delta = increment ? step : -step
        scrollTo(offsetY: contentOffsetY + delta)
    }

    public func resetVisibility() {
        hideTask?.cancel()
        hideTask = nil
        hasReceivedInitialMetrics = false
        if contentOffsetY != 0 {
            contentOffsetY = 0
        }
        if isScrollbarVisible {
            isScrollbarVisible = false
        }
        if isHovered {
            isHovered = false
        }
        if isDragging {
            isDragging = false
        }
    }

    private func revealTemporarily() {
        isScrollbarVisible = true
        if !isHovered && !isDragging {
            scheduleHide()
        }
    }

    private func scheduleHide() {
        hideTask?.cancel()
        let delay = hideDelayNanoseconds
        hideTask = Task { @MainActor [weak self] in
            if delay > 0 {
                try? await Task.sleep(nanoseconds: delay)
            }
            guard let self, !Task.isCancelled else { return }
            if !self.isHovered && !self.isDragging {
                self.isScrollbarVisible = false
            }
        }
    }
}

/// Zero-size AppKit observer placed inside a vertical SwiftUI `ScrollView` so the overlay
/// scrollbar stays synchronized with native trackpad, mouse-wheel, and programmatic scrolling.
public struct VerticalScrollObserver: NSViewRepresentable {
    public let controller: VerticalScrollController

    public init(controller: VerticalScrollController) {
        self.controller = controller
    }

    public func makeCoordinator() -> Coordinator {
        Coordinator(controller: controller)
    }

    public func makeNSView(context: Context) -> ObserverNSView {
        let view = ObserverNSView()
        view.onAttach = { [weak coordinator = context.coordinator] observerView in
            coordinator?.attachIfNeeded(from: observerView)
        }
        return view
    }

    public func updateNSView(_ nsView: ObserverNSView, context: Context) {
        context.coordinator.controller = controller
        context.coordinator.attachIfNeeded(from: nsView)
    }

    public final class ObserverNSView: NSView {
        public var onAttach: ((NSView) -> Void)?

        public override func viewDidMoveToWindow() {
            super.viewDidMoveToWindow()
            onAttach?(self)
        }

        public override func viewDidMoveToSuperview() {
            super.viewDidMoveToSuperview()
            onAttach?(self)
        }

        public override func hitTest(_ point: NSPoint) -> NSView? {
            nil
        }
    }

    @MainActor
    public final class Coordinator: NSObject {
        var controller: VerticalScrollController
        private weak var observedScrollView: NSScrollView?
        private weak var observedDocumentView: NSView?
        private var tokens: [NSObjectProtocol] = []
        private var isSyncScheduled: Bool = false
        private weak var pendingAttachScrollView: NSScrollView?

        public init(controller: VerticalScrollController) {
            self.controller = controller
        }

        deinit {
            for token in tokens {
                NotificationCenter.default.removeObserver(token)
            }
        }

        public func attachIfNeeded(from view: NSView) {
            guard let scrollView = Self.enclosingScrollView(for: view) else { return }
            let documentView = scrollView.documentView

            if observedScrollView === scrollView && observedDocumentView === documentView {
                scheduleDeferredSync(attach: nil)
                return
            }

            let isNewScrollView = observedScrollView !== scrollView
            clearObservers()
            observedScrollView = scrollView
            observedDocumentView = documentView

            let clipView = scrollView.contentView
            clipView.postsBoundsChangedNotifications = true
            clipView.postsFrameChangedNotifications = true
            documentView?.postsFrameChangedNotifications = true

            let center = NotificationCenter.default
            tokens.append(
                center.addObserver(
                    forName: NSView.boundsDidChangeNotification,
                    object: clipView,
                    queue: .main
                ) { [weak self] _ in
                    Task { @MainActor [weak self] in
                        self?.controller.syncFromScrollView()
                    }
                }
            )
            tokens.append(
                center.addObserver(
                    forName: NSView.frameDidChangeNotification,
                    object: clipView,
                    queue: .main
                ) { [weak self] _ in
                    Task { @MainActor [weak self] in
                        self?.controller.syncFromScrollView()
                    }
                }
            )
            if let documentView {
                tokens.append(
                    center.addObserver(
                        forName: NSView.frameDidChangeNotification,
                        object: documentView,
                        queue: .main
                    ) { [weak self] _ in
                        Task { @MainActor [weak self] in
                            self?.controller.syncFromScrollView()
                        }
                    }
                )
            }
            tokens.append(
                center.addObserver(
                    forName: NSScrollView.didLiveScrollNotification,
                    object: scrollView,
                    queue: .main
                ) { [weak self] _ in
                    Task { @MainActor [weak self] in
                        self?.controller.handleLiveScroll()
                    }
                }
            )

            scheduleDeferredSync(attach: isNewScrollView ? scrollView : nil)
        }

        private func scheduleDeferredSync(attach scrollView: NSScrollView?) {
            if let scrollView {
                pendingAttachScrollView = scrollView
            }
            guard !isSyncScheduled else { return }
            isSyncScheduled = true
            DispatchQueue.main.async { [weak self] in
                guard let self else { return }
                self.isSyncScheduled = false
                if let pending = self.pendingAttachScrollView {
                    self.pendingAttachScrollView = nil
                    self.controller.attach(scrollView: pending)
                } else {
                    self.controller.syncFromScrollView()
                }
            }
        }

        private func clearObservers() {
            for token in tokens {
                NotificationCenter.default.removeObserver(token)
            }
            tokens.removeAll()
        }

        private static func enclosingScrollView(for view: NSView) -> NSScrollView? {
            var cursor: NSView? = view.superview
            while let current = cursor {
                if let scrollView = current as? NSScrollView {
                    return scrollView
                }
                cursor = current.superview
            }
            return nil
        }
    }
}

/// Minimalist overlay vertical scrollbar that renders only the thumb with no track background,
/// stays hidden at rest, and fades in while scrolling.
public struct VerticalOverlayScrollbarView: View {
    @ObservedObject public var controller: VerticalScrollController
    @State private var dragStartThumbOffset: CGFloat?

    public init(controller: VerticalScrollController) {
        self.controller = controller
    }

    public var body: some View {
        GeometryReader { geo in
            let trackHeight = max(0, geo.size.height - VerticalScrollbarMetrics.verticalInset * 2)
            let metrics = VerticalScrollbarMetrics(
                contentOffsetY: controller.contentOffsetY,
                viewportHeight: controller.viewportHeight,
                contentHeight: controller.contentHeight,
                trackHeight: trackHeight
            )
            let isVisible = metrics.isScrollable && (controller.isScrollbarVisible || controller.isDragging)
            let isActive = controller.isHovered || controller.isDragging
            let scrollPercent = metrics.maxScrollOffset > 0
                ? Int(round(min(max(controller.contentOffsetY / metrics.maxScrollOffset, 0), 1) * 100))
                : 0

            ZStack(alignment: .topTrailing) {
                Color.clear

                if metrics.isScrollable {
                    RoundedRectangle(
                        cornerRadius: VerticalScrollbarMetrics.cornerRadius,
                        style: .continuous
                    )
                    .fill(Color.primary.opacity(isActive ? 0.55 : 0.34))
                    .frame(
                        width: VerticalScrollbarMetrics.thickness,
                        height: metrics.thumbHeight
                    )
                    .offset(y: VerticalScrollbarMetrics.verticalInset + metrics.thumbOffsetY)
                    .padding(.trailing, VerticalScrollbarMetrics.trailingInset)
                    .opacity(isVisible ? 1 : 0)
                    .animation(.easeInOut(duration: isVisible ? 0.12 : 0.25), value: isVisible)
                }
            }
            .contentShape(Rectangle())
            .onHover { hovering in
                controller.setHovered(hovering)
            }
            .gesture(
                DragGesture(minimumDistance: 0)
                    .onChanged { value in
                        guard metrics.isScrollable else { return }
                        if dragStartThumbOffset == nil {
                            controller.setDragging(true)
                            let localStartY = value.startLocation.y - VerticalScrollbarMetrics.verticalInset
                            let thumbStart = metrics.thumbOffsetY
                            let thumbEnd = metrics.thumbOffsetY + metrics.thumbHeight
                            if localStartY >= thumbStart && localStartY <= thumbEnd {
                                dragStartThumbOffset = thumbStart
                            } else {
                                let centeredThumbOffset = localStartY - metrics.thumbHeight / 2
                                dragStartThumbOffset = centeredThumbOffset
                                let targetOffset = VerticalScrollbarMetrics.contentOffsetY(
                                    forThumbOffsetY: centeredThumbOffset,
                                    thumbHeight: metrics.thumbHeight,
                                    trackHeight: trackHeight,
                                    maxScrollOffset: metrics.maxScrollOffset
                                )
                                controller.scrollTo(offsetY: targetOffset)
                                return
                            }
                        }

                        let startOffset = dragStartThumbOffset ?? metrics.thumbOffsetY
                        let nextThumbOffset = startOffset + value.translation.height
                        let targetOffset = VerticalScrollbarMetrics.contentOffsetY(
                            forThumbOffsetY: nextThumbOffset,
                            thumbHeight: metrics.thumbHeight,
                            trackHeight: trackHeight,
                            maxScrollOffset: metrics.maxScrollOffset
                        )
                        controller.scrollTo(offsetY: targetOffset)
                    }
                    .onEnded { _ in
                        dragStartThumbOffset = nil
                        controller.setDragging(false)
                    }
            )
            .allowsHitTesting(isVisible)
            .accessibilityElement(children: .ignore)
            .accessibilityIdentifier("MainWindowVerticalScrollbar")
            .accessibilityLabel("Vertical scrollbar")
            .accessibilityValue("\(scrollPercent)%")
            .accessibilityAdjustableAction { direction in
                switch direction {
                case .increment:
                    controller.scrollByAccessibilityStep(increment: true)
                case .decrement:
                    controller.scrollByAccessibilityStep(increment: false)
                @unknown default:
                    break
                }
            }
            .accessibilityHidden(!metrics.isScrollable)
        }
        .frame(width: VerticalScrollbarMetrics.hitAreaWidth)
    }
}

/// Vertical scroll container for Main Window pages: suppresses AppKit's legacy/gutter scroller
/// and overlays a bare thumb that only appears while scrolling.
public struct MainWindowScrollView<Content: View>: View {
    @StateObject private var controller = VerticalScrollController()
    private let content: Content

    public init(@ViewBuilder content: () -> Content) {
        self.content = content()
    }

    public var body: some View {
        ScrollView(.vertical, showsIndicators: false) {
            content
                .background(
                    VerticalScrollObserver(controller: controller)
                        .frame(width: 0, height: 0)
                )
        }
        .overlay(alignment: .trailing) {
            VerticalOverlayScrollbarView(controller: controller)
        }
    }
}
