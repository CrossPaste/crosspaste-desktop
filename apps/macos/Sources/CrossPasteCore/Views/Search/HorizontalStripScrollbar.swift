import AppKit
import SwiftUI

/// Pure geometry math for the bottom-docked horizontal card-strip scrollbar, matching Kotlin
/// `SidePasteboardContentView.kt`'s `HorizontalScrollbar` (`thickness = 6pt`, `minThumbWidth = 16pt`).
public struct HorizontalScrollbarMetrics: Equatable, Sendable {
    public static let thickness: CGFloat = 6
    public static let cornerRadius: CGFloat = 3
    public static let minThumbWidth: CGFloat = 16
    public static let hitAreaHeight: CGFloat = 10
    public static let bottomInset: CGFloat = 2
    public static let horizontalInset: CGFloat = 4

    public let isScrollable: Bool
    public let maxScrollOffset: CGFloat
    public let thumbWidth: CGFloat
    public let thumbOffsetX: CGFloat

    public init(
        contentOffsetX: CGFloat,
        viewportWidth: CGFloat,
        contentWidth: CGFloat,
        trackWidth: CGFloat,
        minThumbWidth: CGFloat = HorizontalScrollbarMetrics.minThumbWidth
    ) {
        let maxOffset = max(0, contentWidth - viewportWidth)
        self.maxScrollOffset = maxOffset

        guard maxOffset > 1, contentWidth > 0, viewportWidth > 0, trackWidth > 0 else {
            self.isScrollable = false
            self.thumbWidth = 0
            self.thumbOffsetX = 0
            return
        }

        self.isScrollable = true
        let proportionalWidth = trackWidth * (viewportWidth / contentWidth)
        let clampedThumbWidth = min(trackWidth, max(minThumbWidth, proportionalWidth))
        self.thumbWidth = clampedThumbWidth

        let progress = min(max(contentOffsetX / maxOffset, 0), 1)
        self.thumbOffsetX = (trackWidth - clampedThumbWidth) * progress
    }

    /// Maps a thumb leading position on the track back to a content scroll offset.
    public static func contentOffsetX(
        forThumbOffsetX thumbOffsetX: CGFloat,
        thumbWidth: CGFloat,
        trackWidth: CGFloat,
        maxScrollOffset: CGFloat
    ) -> CGFloat {
        let maxThumbOffset = max(0, trackWidth - thumbWidth)
        guard maxThumbOffset > 0, maxScrollOffset > 0 else { return 0 }
        let progress = min(max(thumbOffsetX / maxThumbOffset, 0), 1)
        return progress * maxScrollOffset
    }
}

/// Tracks horizontal scroll position for the card strip and manages the auto-hide lifecycle so the
/// scrollbar only appears during scrolling (or direct pointer hover/drag) and fades out after 1 s,
/// matching Kotlin `SidePasteboardContentView.kt`.
@MainActor
public final class HorizontalScrollController: ObservableObject {
    @Published public private(set) var contentOffsetX: CGFloat = 0
    @Published public private(set) var viewportWidth: CGFloat = 0
    @Published public private(set) var contentWidth: CGFloat = 0
    @Published public private(set) var isScrollbarVisible: Bool = false
    @Published public private(set) var isHovered: Bool = false
    @Published public private(set) var isDragging: Bool = false

    public var hideDelayNanoseconds: UInt64

    private weak var scrollView: NSScrollView?
    private var hideTask: Task<Void, Never>?
    private var hideDeadlineNs: UInt64 = 0
    private var hasReceivedInitialMetrics: Bool = false

    /// Optional callback invoked when scroll metrics change (e.g. to update `ToStartVisibilityState`
    /// without observing `@Published` scroll properties on `HistoryPanelView`).
    public var onMetricsChanged: ((CGFloat, CGFloat, CGFloat) -> Void)?

    public init(hideDelayNanoseconds: UInt64 = 1_000_000_000) {
        self.hideDelayNanoseconds = hideDelayNanoseconds
    }

    deinit {
        hideTask?.cancel()
    }

    public var isScrollable: Bool {
        contentWidth > viewportWidth + 1 && viewportWidth > 0
    }

    public func attach(scrollView: NSScrollView) {
        let isNewScrollView = self.scrollView !== scrollView
        self.scrollView = scrollView
        if isNewScrollView {
            resetVisibility()
        }
        syncFromScrollView()
    }

    public func syncFromScrollView() {
        guard let scrollView, let documentView = scrollView.documentView else { return }
        let clipBounds = scrollView.contentView.bounds
        updateMetrics(
            contentOffsetX: max(0, clipBounds.origin.x),
            viewportWidth: clipBounds.width,
            contentWidth: documentView.bounds.width
        )
    }

    public func updateMetrics(
        contentOffsetX: CGFloat,
        viewportWidth: CGFloat,
        contentWidth: CGFloat
    ) {
        let clampedOffset = max(0, contentOffsetX)
        let offsetChanged = hasReceivedInitialMetrics && abs(clampedOffset - self.contentOffsetX) > 0.5
        let metricsChanged = abs(self.contentOffsetX - clampedOffset) > 0.25
            || abs(self.viewportWidth - viewportWidth) > 0.25
            || abs(self.contentWidth - contentWidth) > 0.25

        if abs(self.contentOffsetX - clampedOffset) > 0.25 {
            self.contentOffsetX = clampedOffset
        }
        if abs(self.viewportWidth - viewportWidth) > 0.25 {
            self.viewportWidth = viewportWidth
        }
        if abs(self.contentWidth - contentWidth) > 0.25 {
            self.contentWidth = contentWidth
        }
        if metricsChanged {
            onMetricsChanged?(self.contentOffsetX, self.viewportWidth, self.contentWidth)
        }

        if !hasReceivedInitialMetrics && viewportWidth > 0 {
            hasReceivedInitialMetrics = true
        }

        guard isScrollable else {
            cancelScheduledHide()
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

    /// Lightweight live-scroll hook used when `boundsDidChangeNotification` already synced metrics
    /// on the same frame, avoiding redundant scroll-view reads while ensuring the scrollbar stays visible.
    public func revealForLiveScroll() {
        if isScrollable {
            revealTemporarily()
        }
    }

    public func setHovered(_ hovered: Bool) {
        guard isHovered != hovered else { return }
        isHovered = hovered
        guard isScrollable else {
            if isScrollbarVisible {
                isScrollbarVisible = false
            }
            return
        }
        if hovered {
            cancelScheduledHide()
            if !isScrollbarVisible {
                isScrollbarVisible = true
            }
        } else if !isDragging {
            scheduleHide()
        }
    }

    public func setDragging(_ dragging: Bool) {
        guard isDragging != dragging else { return }
        isDragging = dragging
        guard isScrollable else {
            if isScrollbarVisible {
                isScrollbarVisible = false
            }
            return
        }
        if dragging {
            cancelScheduledHide()
            if !isScrollbarVisible {
                isScrollbarVisible = true
            }
        } else if !isHovered {
            scheduleHide()
        }
    }

    public func scrollTo(
        offsetX: CGFloat,
        animated: Bool = false,
        duration: TimeInterval = 0.12
    ) {
        guard let scrollView, let documentView = scrollView.documentView else { return }
        let clipView = scrollView.contentView
        let maxOffset = max(0, documentView.bounds.width - clipView.bounds.width)
        let targetX = min(max(0, offsetX), maxOffset)
        let targetPoint = NSPoint(x: targetX, y: clipView.bounds.origin.y)
        if animated && !NSWorkspace.shared.accessibilityDisplayShouldReduceMotion {
            NSAnimationContext.runAnimationGroup { context in
                context.duration = duration
                context.timingFunction = CAMediaTimingFunction(name: .easeOut)
                clipView.animator().setBoundsOrigin(targetPoint)
            } completionHandler: { [weak self, weak scrollView] in
                Task { @MainActor [weak self, weak scrollView] in
                    if let scrollView {
                        scrollView.reflectScrolledClipView(scrollView.contentView)
                    }
                    self?.syncFromScrollView()
                }
            }
        } else {
            clipView.scroll(to: targetPoint)
            scrollView.reflectScrolledClipView(clipView)
            syncFromScrollView()
        }
    }

    public func scrollToLeading(
        isRightToLeft: Bool = false,
        animated: Bool = false,
        duration: TimeInterval = 0.18
    ) {
        guard let scrollView, let documentView = scrollView.documentView else { return }
        let targetX: CGFloat
        if isRightToLeft {
            targetX = max(0, documentView.bounds.width - scrollView.contentView.bounds.width)
        } else {
            targetX = 0
        }
        scrollTo(offsetX: targetX, animated: animated, duration: duration)
    }

    /// Ensures the card at `index` is fully visible inside the horizontal scroll viewport,
    /// scrolling minimally only when clipped or off-screen so already-visible cards do not jump.
    /// Returns `true` when an attached `NSScrollView` handled (or confirmed no-op for) the request.
    @discardableResult
    public func ensureCardVisible(
        at index: Int,
        cardSize: CGFloat,
        spacing: CGFloat,
        animated: Bool = true,
        isRightToLeft: Bool = false
    ) -> Bool {
        guard index >= 0, let scrollView, let documentView = scrollView.documentView else {
            return false
        }
        let clipView = scrollView.contentView
        let viewportWidth = clipView.bounds.width
        guard viewportWidth > 0 else { return false }

        let stride = max(1, cardSize + spacing)
        let cardLeft: CGFloat
        let cardRight: CGFloat
        if isRightToLeft {
            let rightEdge = max(documentView.bounds.width, viewportWidth)
            cardRight = rightEdge - spacing - CGFloat(index) * stride
            cardLeft = cardRight - cardSize
        } else {
            cardLeft = spacing + CGFloat(index) * stride
            cardRight = cardLeft + cardSize
        }
        let viewportLeft = max(0, clipView.bounds.origin.x)
        let viewportRight = viewportLeft + viewportWidth

        if cardLeft < viewportLeft + spacing {
            scrollTo(offsetX: max(0, cardLeft - spacing), animated: animated)
        } else if cardRight + spacing > viewportRight {
            scrollTo(offsetX: max(0, cardRight + spacing - viewportWidth), animated: animated)
        }
        return true
    }

    /// Computes the horizontal center X (in the scroll viewport's coordinate space) of the card at
    /// `index` directly from live `NSScrollView` bounds, avoiding per-card `GeometryReader` +
    /// `PreferenceKey` propagation during scrolling.
    public func cardCenterX(
        at index: Int,
        cardSize: CGFloat,
        spacing: CGFloat,
        isRightToLeft: Bool = false
    ) -> CGFloat? {
        guard index >= 0 else { return nil }
        let offsetX: CGFloat
        let currentViewportWidth: CGFloat
        let currentContentWidth: CGFloat
        if let scrollView, let documentView = scrollView.documentView {
            let clipBounds = scrollView.contentView.bounds
            offsetX = max(0, clipBounds.origin.x)
            currentViewportWidth = clipBounds.width
            currentContentWidth = documentView.bounds.width
        } else {
            offsetX = max(0, contentOffsetX)
            currentViewportWidth = viewportWidth
            currentContentWidth = contentWidth
        }

        let stride = max(1, cardSize + spacing)
        let leadingOffset = spacing + CGFloat(index) * stride + cardSize / 2.0
        if isRightToLeft {
            let rightEdge = max(currentContentWidth, currentViewportWidth)
            guard rightEdge > 0 else { return nil }
            return rightEdge - leadingOffset - offsetX
        }
        return leadingOffset - offsetX
    }

    public func scrollByAccessibilityStep(increment: Bool) {
        guard isScrollable else { return }
        let step = max(1, viewportWidth * 0.8)
        let delta = increment ? step : -step
        scrollTo(offsetX: contentOffsetX + delta)
    }

    public func resetVisibility() {
        cancelScheduledHide()
        hasReceivedInitialMetrics = false
        if contentOffsetX != 0 {
            contentOffsetX = 0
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

    private func cancelScheduledHide() {
        hideTask?.cancel()
        hideTask = nil
        hideDeadlineNs = 0
    }

    private func revealTemporarily() {
        if !isScrollbarVisible {
            isScrollbarVisible = true
        }
        if !isHovered && !isDragging {
            scheduleHide()
        }
    }

    /// Coalesces continuous scroll frames onto a single sleeping `Task` by extending a monotonic
    /// deadline instead of cancelling and re-allocating a new `Task` on every frame.
    private func scheduleHide() {
        let now = DispatchTime.now().uptimeNanoseconds
        let delay = hideDelayNanoseconds
        hideDeadlineNs = now &+ delay
        guard hideTask == nil else { return }
        hideTask = Task { @MainActor [weak self] in
            while let self, !Task.isCancelled {
                let current = DispatchTime.now().uptimeNanoseconds
                if current < self.hideDeadlineNs {
                    let remaining = self.hideDeadlineNs - current
                    try? await Task.sleep(nanoseconds: remaining)
                    continue
                }
                break
            }
            guard let self else { return }
            self.hideTask = nil
            guard !Task.isCancelled else { return }
            if !self.isHovered && !self.isDragging && self.isScrollbarVisible {
                self.isScrollbarVisible = false
            }
        }
    }
}

/// Tracks whether the floating "scroll back to start" button should be visible without invalidating
/// `HistoryPanelView` on every scroll frame or card appear/disappear, derived directly from scroll
/// metrics so in-place card deletions never leave stale visible indices behind.
@MainActor
public final class ToStartVisibilityState: ObservableObject {
    @Published public private(set) var isVisible: Bool = false

    private var contentOffsetX: CGFloat = 0
    private var viewportWidth: CGFloat = 0
    private var contentWidth: CGFloat = 0
    private var cardSize: CGFloat = SearchWindowMetrics.defaultCardSize
    private var spacing: CGFloat = SearchWindowMetrics.padding
    private var isRightToLeft: Bool = false

    public init() {}

    public func updateScrollMetrics(
        contentOffsetX: CGFloat,
        viewportWidth: CGFloat,
        contentWidth: CGFloat
    ) {
        self.contentOffsetX = max(0, contentOffsetX)
        self.viewportWidth = max(0, viewportWidth)
        self.contentWidth = max(0, contentWidth)
        recompute()
    }

    public func updateCardMetrics(
        cardSize: CGFloat,
        spacing: CGFloat,
        isRightToLeft: Bool = false
    ) {
        self.cardSize = cardSize
        self.spacing = spacing
        self.isRightToLeft = isRightToLeft
        recompute()
    }

    public func reset() {
        contentOffsetX = 0
        if isVisible {
            isVisible = false
        }
    }

    private func recompute() {
        guard viewportWidth > 0, contentWidth > viewportWidth + 1 else {
            if isVisible {
                isVisible = false
            }
            return
        }
        let maxOffset = max(0, contentWidth - viewportWidth)
        let distanceFromStart = isRightToLeft
            ? max(0, maxOffset - contentOffsetX)
            : max(0, contentOffsetX)
        let slotWidth = max(1, cardSize + spacing)
        let visibleCount = max(1, Int(viewportWidth / slotWidth))
        let firstVisible = Int(floor(distanceFromStart / slotWidth))
        let next = firstVisible >= visibleCount * 3
        if isVisible != next {
            isVisible = next
        }
    }
}

/// Non-publishing lifetime box owning `HorizontalScrollController` and `ToStartVisibilityState`
/// so `HistoryPanelView` retains them via `@StateObject` without subscribing its own `body` to
/// per-frame scroll offset publications.
@MainActor
public final class CardStripScrollStateBox: ObservableObject {
    public let controller: HorizontalScrollController
    public let toStartState: ToStartVisibilityState

    public init(
        controller: HorizontalScrollController? = nil,
        toStartState: ToStartVisibilityState? = nil
    ) {
        let resolvedController = controller ?? HorizontalScrollController()
        let resolvedToStartState = toStartState ?? ToStartVisibilityState()
        self.controller = resolvedController
        self.toStartState = resolvedToStartState
        resolvedController.onMetricsChanged = { [weak resolvedToStartState] offsetX, viewportWidth, contentWidth in
            resolvedToStartState?.updateScrollMetrics(
                contentOffsetX: offsetX,
                viewportWidth: viewportWidth,
                contentWidth: contentWidth
            )
        }
    }
}

/// Zero-size AppKit observer placed inside the horizontal SwiftUI `ScrollView` so the custom
/// bottom-docked scrollbar stays synchronized with native trackpad, mouse-wheel, and programmatic
/// scrolling.
public struct HorizontalScrollObserver: NSViewRepresentable {
    public let controller: HorizontalScrollController

    public init(controller: HorizontalScrollController) {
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
        let controllerChanged = context.coordinator.controller !== controller
        context.coordinator.controller = controller
        context.coordinator.attachIfNeeded(from: nsView, forceSyncIfAlreadyAttached: controllerChanged)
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
        var controller: HorizontalScrollController
        private weak var observedScrollView: NSScrollView?
        private weak var observedDocumentView: NSView?
        private var tokens: [NSObjectProtocol] = []
        private var isSyncScheduled: Bool = false
        private var pendingLiveScrollReveal: Bool = false
        private weak var pendingAttachScrollView: NSScrollView?

        public init(controller: HorizontalScrollController) {
            self.controller = controller
        }

        deinit {
            for token in tokens {
                NotificationCenter.default.removeObserver(token)
            }
        }

        public func attachIfNeeded(from view: NSView, forceSyncIfAlreadyAttached: Bool = false) {
            guard let scrollView = Self.enclosingScrollView(for: view) else { return }
            let documentView = scrollView.documentView

            if observedScrollView === scrollView && observedDocumentView === documentView {
                if forceSyncIfAlreadyAttached {
                    scheduleDeferredSync(attach: nil)
                }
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
            let enqueueCoalescedSync: @Sendable (Bool) -> Void = { [weak self] revealLiveScroll in
                if Thread.isMainThread {
                    MainActor.assumeIsolated {
                        self?.scheduleDeferredSync(attach: nil, revealLiveScroll: revealLiveScroll)
                    }
                } else {
                    DispatchQueue.main.async { [weak self] in
                        MainActor.assumeIsolated {
                            self?.scheduleDeferredSync(attach: nil, revealLiveScroll: revealLiveScroll)
                        }
                    }
                }
            }

            tokens.append(
                center.addObserver(
                    forName: NSView.boundsDidChangeNotification,
                    object: clipView,
                    queue: nil
                ) { _ in
                    enqueueCoalescedSync(false)
                }
            )
            tokens.append(
                center.addObserver(
                    forName: NSView.frameDidChangeNotification,
                    object: clipView,
                    queue: nil
                ) { _ in
                    enqueueCoalescedSync(false)
                }
            )
            if let documentView {
                tokens.append(
                    center.addObserver(
                        forName: NSView.frameDidChangeNotification,
                        object: documentView,
                        queue: nil
                    ) { _ in
                        enqueueCoalescedSync(false)
                    }
                )
            }
            tokens.append(
                center.addObserver(
                    forName: NSScrollView.didLiveScrollNotification,
                    object: scrollView,
                    queue: nil
                ) { _ in
                    enqueueCoalescedSync(true)
                }
            )

            scheduleDeferredSync(attach: isNewScrollView ? scrollView : nil)
        }

        /// Coalesces attach, bounds, frame, and live-scroll notifications onto a single main-queue
        /// turn so `@Published` scroll properties are never mutated synchronously inside a SwiftUI
        /// view update pass and rapid 120 Hz scroll notifications never spawn redundant `Task`s.
        private func scheduleDeferredSync(attach scrollView: NSScrollView?, revealLiveScroll: Bool = false) {
            if let scrollView {
                pendingAttachScrollView = scrollView
            }
            if revealLiveScroll {
                pendingLiveScrollReveal = true
            }
            guard !isSyncScheduled else { return }
            isSyncScheduled = true
            DispatchQueue.main.async { [weak self] in
                guard let self else { return }
                self.isSyncScheduled = false
                let shouldReveal = self.pendingLiveScrollReveal
                self.pendingLiveScrollReveal = false
                if let pending = self.pendingAttachScrollView {
                    self.pendingAttachScrollView = nil
                    self.controller.attach(scrollView: pending)
                } else {
                    self.controller.syncFromScrollView()
                }
                if shouldReveal {
                    self.controller.revealForLiveScroll()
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

/// Bottom-docked overlay horizontal scrollbar that sits inside the bottom padding strip below the
/// square paste cards, stays hidden at rest, and fades in while scrolling or hovering.
public struct HorizontalStripScrollbarView: View {
    @ObservedObject public var controller: HorizontalScrollController
    @State private var dragStartThumbOffset: CGFloat?

    public init(controller: HorizontalScrollController) {
        self.controller = controller
    }

    public var body: some View {
        GeometryReader { geo in
            let trackWidth = max(0, geo.size.width - HorizontalScrollbarMetrics.horizontalInset * 2)
            let metrics = HorizontalScrollbarMetrics(
                contentOffsetX: controller.contentOffsetX,
                viewportWidth: controller.viewportWidth,
                contentWidth: controller.contentWidth,
                trackWidth: trackWidth
            )
            let isVisible = metrics.isScrollable && (controller.isScrollbarVisible || controller.isHovered || controller.isDragging)
            let isActive = controller.isHovered || controller.isDragging
            let scrollPercent = metrics.maxScrollOffset > 0
                ? Int(round(min(max(controller.contentOffsetX / metrics.maxScrollOffset, 0), 1) * 100))
                : 0

            ZStack(alignment: .bottomLeading) {
                Color.clear

                if metrics.isScrollable {
                    RoundedRectangle(
                        cornerRadius: HorizontalScrollbarMetrics.cornerRadius,
                        style: .continuous
                    )
                    .fill(Color.primary.opacity(isActive ? 0.62 : 0.36))
                    .frame(
                        width: metrics.thumbWidth,
                        height: HorizontalScrollbarMetrics.thickness
                    )
                    .offset(x: HorizontalScrollbarMetrics.horizontalInset + metrics.thumbOffsetX)
                    .padding(.bottom, HorizontalScrollbarMetrics.bottomInset)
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
                            let localStartX = value.startLocation.x - HorizontalScrollbarMetrics.horizontalInset
                            let thumbStart = metrics.thumbOffsetX
                            let thumbEnd = metrics.thumbOffsetX + metrics.thumbWidth
                            if localStartX >= thumbStart && localStartX <= thumbEnd {
                                dragStartThumbOffset = thumbStart
                            } else {
                                let centeredThumbOffset = localStartX - metrics.thumbWidth / 2
                                dragStartThumbOffset = centeredThumbOffset
                                let targetOffset = HorizontalScrollbarMetrics.contentOffsetX(
                                    forThumbOffsetX: centeredThumbOffset,
                                    thumbWidth: metrics.thumbWidth,
                                    trackWidth: trackWidth,
                                    maxScrollOffset: metrics.maxScrollOffset
                                )
                                controller.scrollTo(offsetX: targetOffset)
                                return
                            }
                        }

                        let startOffset = dragStartThumbOffset ?? metrics.thumbOffsetX
                        let nextThumbOffset = startOffset + value.translation.width
                        let targetOffset = HorizontalScrollbarMetrics.contentOffsetX(
                            forThumbOffsetX: nextThumbOffset,
                            thumbWidth: metrics.thumbWidth,
                            trackWidth: trackWidth,
                            maxScrollOffset: metrics.maxScrollOffset
                        )
                        controller.scrollTo(offsetX: targetOffset)
                    }
                    .onEnded { _ in
                        dragStartThumbOffset = nil
                        controller.setDragging(false)
                    }
            )
            .allowsHitTesting(metrics.isScrollable)
            .accessibilityElement(children: .ignore)
            .accessibilityIdentifier("ClipboardHistoryHorizontalScrollbar")
            .accessibilityLabel("Clipboard history scrollbar")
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
        .frame(height: HorizontalScrollbarMetrics.hitAreaHeight)
    }
}

/// Decision produced by `HorizontalWheelScrollTranslator` for a macOS scroll-wheel / trackpad event
/// over a horizontal-only `NSScrollView`.
public enum HorizontalWheelScrollDecision: Equatable, Sendable {
    /// Leave the event untouched so AppKit's native `NSScrollView` handles horizontal trackpad
    /// gestures, inertia, and rubber-banding.
    case passThrough
    /// Apply `deltaX` immediately to `clipView` and consume the event (precise trackpad/smooth-scroll
    /// vertical-to-horizontal translation, or discrete wheel with Reduce Motion enabled).
    case scrollImmediately(deltaX: CGFloat)
    /// Accumulate `deltaX` into a display-synced smooth wheel animation and consume the event
    /// (discrete mouse wheel without Reduce Motion).
    case scrollSmoothly(deltaX: CGFloat)
}

/// Stateful per-gesture axis locker that converts vertical two-finger trackpad swipes (even with
/// slight horizontal finger drift) and discrete vertical mouse wheels into horizontal scrolling,
/// while passing horizontal trackpad swipes through untouched to AppKit's native `NSScrollView`.
public struct HorizontalWheelScrollTranslator: Sendable {
    private enum GestureAxisLock: Sendable {
        case undecided
        case verticalToHorizontal
        case nativeHorizontal
    }

    public static let discreteWheelStepPoints: CGFloat = 40.0
    public static let verticalDominanceRatio: CGFloat = 1.25

    private var axisLock: GestureAxisLock = .undecided

    public init() {}

    public mutating func reset() {
        axisLock = .undecided
    }

    public mutating func decide(
        deltaX: CGFloat,
        deltaY: CGFloat,
        hasPreciseDeltas: Bool,
        phase: NSEvent.Phase,
        momentumPhase: NSEvent.Phase,
        reduceMotion: Bool
    ) -> HorizontalWheelScrollDecision {
        let isDiscreteWheel = !hasPreciseDeltas && phase.isEmpty && momentumPhase.isEmpty
        if isDiscreteWheel {
            axisLock = .undecided
            guard deltaX == 0, deltaY != 0 else { return .passThrough }
            let stepX = -deltaY * Self.discreteWheelStepPoints
            return reduceMotion ? .scrollImmediately(deltaX: stepX) : .scrollSmoothly(deltaX: stepX)
        }

        // Third-party smooth-scroll mice (e.g. MOS / LinearMouse) emit precise deltas without touch phases.
        if phase.isEmpty && momentumPhase.isEmpty {
            axisLock = .undecided
            guard deltaY != 0, abs(deltaY) > abs(deltaX) * Self.verticalDominanceRatio else {
                return .passThrough
            }
            return .scrollImmediately(deltaX: -deltaY)
        }

        if phase.contains(.began) || phase.contains(.mayBegin) {
            axisLock = .undecided
        }

        if axisLock == .undecided {
            if deltaX == 0 && deltaY == 0 {
                return .passThrough
            }
            if abs(deltaY) > abs(deltaX) * Self.verticalDominanceRatio {
                axisLock = .verticalToHorizontal
            } else {
                axisLock = .nativeHorizontal
            }
        }

        let decision: HorizontalWheelScrollDecision
        switch axisLock {
        case .verticalToHorizontal:
            decision = .scrollImmediately(deltaX: -deltaY)
        case .nativeHorizontal, .undecided:
            decision = .passThrough
        }

        if phase.contains(.cancelled) || momentumPhase.contains(.ended) || momentumPhase.contains(.cancelled) {
            axisLock = .undecided
        }
        return decision
    }
}

/// Display-synced (`CADisplayLink`) exponential smoother for discrete vertical mouse wheels over
/// horizontal `NSScrollView`s so each wheel detent glides smoothly at native 60/120 Hz instead of
/// teleporting abruptly in 40 pt steps.
@MainActor
public final class SmoothHorizontalWheelAnimator: NSObject {
    private weak var scrollView: NSScrollView?
    private var displayLink: CADisplayLink?
    private var targetOffsetX: CGFloat = 0
    private var lastAppliedOffsetX: CGFloat?
    private var lastTimestamp: CFTimeInterval?

    public override init() {
        super.init()
    }

    deinit {
        displayLink?.invalidate()
    }

    public func addDelta(_ deltaX: CGFloat, to targetScrollView: NSScrollView) {
        guard let documentView = targetScrollView.documentView else { return }
        let clipView = targetScrollView.contentView
        let maxX = max(0, documentView.bounds.width - clipView.bounds.width)
        guard maxX > 0 else {
            stop()
            return
        }

        if scrollView !== targetScrollView {
            stop()
            scrollView = targetScrollView
            targetOffsetX = clipView.bounds.origin.x
        } else if displayLink == nil {
            targetOffsetX = clipView.bounds.origin.x
        }

        targetOffsetX = min(max(0, targetOffsetX + deltaX), maxX)
        if abs(targetOffsetX - clipView.bounds.origin.x) < 0.25 {
            stop()
            return
        }

        if displayLink == nil {
            lastTimestamp = nil
            lastAppliedOffsetX = clipView.bounds.origin.x
            let link = targetScrollView.displayLink(target: self, selector: #selector(handleDisplayLink(_:)))
            link.add(to: .main, forMode: .common)
            displayLink = link
        }
    }

    public func stop() {
        displayLink?.invalidate()
        displayLink = nil
        lastAppliedOffsetX = nil
        lastTimestamp = nil
        scrollView = nil
    }

    @objc private func handleDisplayLink(_ link: CADisplayLink) {
        guard let scrollView, let documentView = scrollView.documentView else {
            stop()
            return
        }
        let clipView = scrollView.contentView
        let currentX = clipView.bounds.origin.x
        // Yield immediately if a programmatic scroll, scrollbar drag, or trackpad gesture moved clipView.
        if let lastApplied = lastAppliedOffsetX, abs(currentX - lastApplied) > 1.0 {
            stop()
            return
        }

        let maxX = max(0, documentView.bounds.width - clipView.bounds.width)
        let clampedTarget = min(max(0, targetOffsetX), maxX)
        targetOffsetX = clampedTarget

        let remaining = clampedTarget - currentX
        if abs(remaining) < 0.5 {
            clipView.scroll(to: NSPoint(x: clampedTarget, y: clipView.bounds.origin.y))
            scrollView.reflectScrolledClipView(clipView)
            stop()
            return
        }

        let dt: CFTimeInterval
        if let lastTimestamp {
            dt = min(max(link.timestamp - lastTimestamp, 1.0 / 240.0), 1.0 / 20.0)
        } else {
            dt = min(max(link.targetTimestamp - link.timestamp, 1.0 / 240.0), 1.0 / 30.0)
        }
        lastTimestamp = link.timestamp

        let factor = CGFloat(1.0 - exp(-dt * 18.0))
        let nextX = min(max(0, currentX + remaining * factor), maxX)
        lastAppliedOffsetX = nextX
        clipView.scroll(to: NSPoint(x: nextX, y: clipView.bounds.origin.y))
        scrollView.reflectScrolledClipView(clipView)
    }
}
