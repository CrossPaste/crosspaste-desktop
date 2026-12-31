import AppKit
import Carbon.HIToolbox
import Combine
import CrossPasteFFI
import QuartzCore
import SwiftUI

/// Actions routed from panel-level keyboard shortcuts.
public enum PanelKeyShortcutAction: Equatable, Sendable {
    case quickPaste(index: Int)
    case selectNext
    case selectPrev
    case openDetail
    case deleteSelected
}

/// Pure shortcut router for the bottom search panel so modifier masking (including Caps Lock),
/// text-editing focus protection (`⌘⌫`), IME composition, and sheet/popover priority can be
/// verified directly in unit tests.
public enum PanelKeyShortcutRouter {
    /// Only the four shortcut modifiers matter; `.capsLock`, `.numericPad`, `.function`, etc. are ignored.
    public static let relevantModifiers: NSEvent.ModifierFlags = [.control, .option, .shift, .command]

    public static func shouldShowTop9Badges(modifierFlags: NSEvent.ModifierFlags) -> Bool {
        modifierFlags.intersection(relevantModifiers) == .control
    }

    public static func route(
        modifierFlags: NSEvent.ModifierFlags,
        keyCode: UInt16,
        charactersIgnoringModifiers: String?,
        isEditingText: Bool,
        hasMarkedText: Bool,
        hasAttachedSheet: Bool,
        isPanelKeyWindow: Bool
    ) -> PanelKeyShortcutAction? {
        guard isPanelKeyWindow, !hasAttachedSheet, !hasMarkedText else {
            return nil
        }

        let mods = modifierFlags.intersection(relevantModifiers)

        if mods == .control,
           let chars = charactersIgnoringModifiers,
           let digit = Int(chars),
           (1...9).contains(digit)
        {
            return .quickPaste(index: digit - 1)
        }

        if mods == .control, let chars = charactersIgnoringModifiers?.lowercased() {
            if chars == "n" {
                return .selectNext
            }
            if chars == "p" {
                return .selectPrev
            }
        }

        if mods == .command, charactersIgnoringModifiers?.lowercased() == "y" {
            return .openDetail
        }

        // Never intercept Cmd+Backspace while a text field (search box or tag popover) is active.
        if mods == .command, keyCode == 51, !isEditingText {
            return .deleteSelected
        }

        return nil
    }
}

/// Non-activating floating NSPanel configured at initialization with the public `.nonactivatingPanel`
/// style mask so it can accept keyboard input and IME composition without activating the host app.
public final class CrossPastePanel: NSPanel {
    private static let backdropLayerIdentifier = NSUserInterfaceItemIdentifier("CrossPasteBackgroundLayer")

    private let backdropContainer: NSView
    public private(set) var appliedBackdropIsDark: Bool?

    public init(contentRect: NSRect) {
        self.backdropContainer = NSView(frame: NSRect(origin: .zero, size: contentRect.size))
        self.backdropContainer.autoresizingMask = [.width, .height]
        self.backdropContainer.wantsLayer = true
        self.backdropContainer.layer?.backgroundColor = NSColor.clear.cgColor

        super.init(
            contentRect: contentRect,
            styleMask: [.nonactivatingPanel, .borderless],
            backing: .buffered,
            defer: true
        )
        isFloatingPanel = true
        // Match Kotlin MacosApi.swift (`CGWindowLevelForKey(.popUpMenuWindow)`), keeping the
        // bottom-docked search window above the Dock and regular windows.
        level = NSWindow.Level(rawValue: Int(CGWindowLevelForKey(.popUpMenuWindow)))
        isMovableByWindowBackground = false
        hidesOnDeactivate = false
        isReleasedWhenClosed = false
        backgroundColor = .clear
        isOpaque = false
        hasShadow = true
        autorecalculatesKeyViewLoop = false
        collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .transient]
        contentView = backdropContainer
    }

    public override var canBecomeKey: Bool { true }
    public override var canBecomeMain: Bool { false }

    /// Preserve the exact bottom-docked, full-width frame requested by the controller without
    /// AppKit shifting it off the bottom/left screen edge.
    public override func constrainFrameRect(_ frameRect: NSRect, to screen: NSScreen?) -> NSRect {
        frameRect
    }

    /// Installs the SwiftUI hosting view above the native glass/blur backdrop layer.
    public func installHostedView(_ hosting: NSView) {
        if contentView !== backdropContainer {
            contentView = backdropContainer
        }
        hosting.wantsLayer = true
        hosting.layer?.backgroundColor = NSColor.clear.cgColor
        hosting.autoresizingMask = [.width, .height]
        hosting.frame = backdropContainer.bounds
        if hosting.superview !== backdropContainer {
            backdropContainer.addSubview(hosting)
        }
    }

    /// Applies the Kotlin-parity macOS acrylic/Liquid Glass backdrop (`MacosApi.swift`):
    /// `.vibrantLight` / `.vibrantDark` window appearance paired with `NSGlassEffectView` on
    /// macOS 26+ (arm64) or `NSVisualEffectView` (`.behindWindow`, `.active`) fallback.
    public func applyAcrylicBackdrop(isDark: Bool) {
        let hasBackdrop = backdropContainer.subviews.contains { $0.identifier == Self.backdropLayerIdentifier }
        guard appliedBackdropIsDark != isDark || !hasBackdrop else { return }

        appliedBackdropIsDark = isDark
        appearance = nil
        appearance = NSAppearance(named: isDark ? .vibrantDark : .vibrantLight)

        backdropContainer.subviews
            .filter { $0.identifier == Self.backdropLayerIdentifier }
            .forEach { $0.removeFromSuperview() }

        let backdropView = makeBackdropView(bounds: backdropContainer.bounds)
        backdropView.identifier = Self.backdropLayerIdentifier
        if let firstSubview = backdropContainer.subviews.first {
            backdropContainer.addSubview(backdropView, positioned: .below, relativeTo: firstSubview)
        } else {
            backdropContainer.addSubview(backdropView)
        }
    }

    public func removeBackdrop() {
        appliedBackdropIsDark = nil
        backdropContainer.subviews
            .filter { $0.identifier == Self.backdropLayerIdentifier }
            .forEach { $0.removeFromSuperview() }
    }

    private func makeBackdropView(bounds: NSRect) -> NSView {
        #if arch(arm64)
        if #available(macOS 26.0, *),
           let glassContainerType = NSClassFromString("NSGlassEffectContainerView") as? NSView.Type,
           let glassViewType = NSClassFromString("NSGlassEffectView") as? NSView.Type
        {
            let glassContainer = glassContainerType.init(frame: bounds)
            glassContainer.autoresizingMask = [.width, .height]

            let glassView = glassViewType.init(frame: glassContainer.bounds)
            glassView.autoresizingMask = [.width, .height]
            if glassView.responds(to: NSSelectorFromString("setCornerRadius:")) {
                glassView.setValue(CGFloat(0), forKey: "cornerRadius")
            }

            glassContainer.addSubview(glassView)
            return glassContainer
        }
        #endif

        let blurView = NSVisualEffectView(frame: bounds)
        blurView.autoresizingMask = [.width, .height]
        blurView.blendingMode = .behindWindow
        blurView.state = .active
        if let specificMaterial = NSVisualEffectView.Material(rawValue: 26) {
            blurView.material = specificMaterial
        } else {
            blurView.material = .hudWindow
        }
        return blurView
    }
}

@MainActor
public final class FloatingPanelController: NSObject, NSWindowDelegate {
    public let store: HistoryStore
    public var statusItemScreenFrameProvider: (() -> NSRect?)?
    public var onOpenSettings: (() -> Void)?
    public var onOpenTutorial: (() -> Void)?
    public private(set) var showTutorialButton: Bool = false

    /// Search panel always reopens at the latest items (index 0), so tear down hidden UI and
    /// transient caches immediately on the next main-actor turn after `hidePanel` without waiting.
    public nonisolated static let defaultIdleTeardownDelaySeconds: TimeInterval = 0

    private let lifecycle: AppLifecycleController
    private let notificationStore: NotificationStore?
    private let pluginsStore: PluginsStore?
    private let pasteController: PasteActionController
    private let permissionChecker: AccessibilityPermissionChecking
    private let fallbackHUD: FallbackHUD
    private let idleTeardownDelaySeconds: TimeInterval
    private var panel: CrossPastePanel?
    private var lastPanelFrame: NSRect
    private let bubbleController: BubbleWindowController

    private var hostingView: NSHostingView<HistoryPanelView>?
    private var idleTeardownTask: Task<Void, Never>?
    private var isShowingHeightPreview = false
    private var previousApp: NSRunningApplication?
    private var outsideClickMonitor: Any?
    private var localKeyMonitor: Any?
    private var localFlagsMonitor: Any?
    private var localScrollMonitor: Any?
    private var systemThemeObserver: NSObjectProtocol?
    private var systemAppearanceCancellable: AnyCancellable?
    private var focusToken: Int = 0
    private let typeFilterMenuPresenter = TypeFilterMenuPresenter()
    private var latestSearchFieldFrame: CGRect = .zero
    private var zoneBeforeTypeMenu: SearchFocusZone = .pasteList
    private var activeBubblePasteId: Int64?
    private var cardCenterXResolver: (@MainActor (Int64) -> CGFloat?)?
    private var wheelScrollTranslator = HorizontalWheelScrollTranslator()
    private let smoothWheelAnimator = SmoothHorizontalWheelAnimator()

    /// Controls whether bare Escape dismisses the search window (default `true`; wired by
    /// `AppDelegate` to reflect whether `hide_window` is bound to `Esc`).
    public var isEscapeHideEnabled: () -> Bool = { true }

    /// Resolves the configured system paste keystroke + display label from `ShortcutsStore`.
    public var pasteShortcutProvider: (() -> (keyCode: CGKeyCode, flags: CGEventFlags, display: String))?

    /// Invoked right before dispatching a synthetic paste keystroke so global hotkeys are
    /// temporarily suppressed (matching Kotlin `ShortcutKeysListener.beginPasteSuppression`).
    public var onBeforeSendPasteKeystroke: (() -> Void)?

    public var isVisible: Bool {
        panel?.isVisible ?? false
    }

    public var isBubbleVisible: Bool {
        bubbleController.isVisible
    }

    public var bubbleFrame: NSRect {
        bubbleController.panelFrame
    }

    public var panelFrame: NSRect {
        panel?.frame ?? lastPanelFrame
    }

    public var panelAppearanceName: NSAppearance.Name? {
        if let panel {
            return panel.appearance?.name
        }
        return Self.resolveIsDark(themeMode: store.themeMode) ? .vibrantDark : .vibrantLight
    }

    /// True while the underlying `CrossPastePanel` or SwiftUI `NSHostingView` is resident.
    public var hasResidentPanel: Bool {
        panel != nil || hostingView != nil
    }

    internal var activePanelForPerf: CrossPastePanel? {
        panel
    }

    internal var suppressAutoHideForPerf: Bool = false

    internal func findVirtualizedCardScrollView() -> VirtualizedCardScrollView? {
        guard let root = panel?.contentView else { return nil }
        return Self.findDescendant(ofType: VirtualizedCardScrollView.self, in: root)
    }

    private static func findDescendant<T: NSView>(ofType type: T.Type, in view: NSView) -> T? {
        if let matched = view as? T {
            return matched
        }
        for subview in view.subviews {
            if let found = findDescendant(ofType: type, in: subview) {
                return found
            }
        }
        return nil
    }

    public var typeFilterMenuAppearanceName: NSAppearance.Name? {
        typeFilterMenuPresenter.presentedPanelAppearanceName
    }

    public var isTypeFilterMenuPresented: Bool {
        typeFilterMenuPresenter.isPresented
    }

    /// Resolves whether the search panel should render in dark mode given the configured
    /// `ThemeMode` and the host's current system appearance.
    public static func resolveIsDark(
        themeMode: ThemeMode,
        systemAppearance: NSAppearance? = nil
    ) -> Bool {
        let isSystemDark: Bool
        if let systemAppearance {
            isSystemDark = systemAppearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua
        } else if let effective = NSApp?.effectiveAppearance {
            isSystemDark = effective.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua
        } else {
            isSystemDark = SystemAppearanceObserver.detectSystemIsDark()
        }
        return CrossPasteFFI.resolveIsDark(themeMode: themeMode, isSystemDark: isSystemDark)
    }

    public init(
        store: HistoryStore,
        lifecycle: AppLifecycleController,
        notificationStore: NotificationStore? = nil,
        pluginsStore: PluginsStore? = nil,
        pasteController: PasteActionController? = nil,
        permissionChecker: AccessibilityPermissionChecking = SystemAccessibilityChecker(),
        fallbackHUD: FallbackHUD? = nil,
        idleTeardownDelaySeconds: TimeInterval = FloatingPanelController.defaultIdleTeardownDelaySeconds
    ) {
        self.store = store
        self.lifecycle = lifecycle
        self.notificationStore = notificationStore
        self.pluginsStore = pluginsStore
        self.pasteController = pasteController ?? PasteActionController()
        self.permissionChecker = permissionChecker
        self.fallbackHUD = fallbackHUD ?? FallbackHUD()
        self.idleTeardownDelaySeconds = max(idleTeardownDelaySeconds, 0)
        self.lastPanelFrame = NSRect(x: 0, y: 0, width: 1200, height: SearchWindowMetrics.defaultHeight)
        self.bubbleController = BubbleWindowController(localeStore: store.localeStore)
        super.init()
        self.bubbleController.onClosed = { [weak self] restoreSearchFocus in
            guard let self else { return }
            self.activeBubblePasteId = nil
            if self.panel != nil {
                self.rebuildContentView()
            }
            if restoreSearchFocus, let panel = self.panel, panel.isVisible {
                panel.orderFrontRegardless()
                panel.makeKey()
            }
        }
        self.bubbleController.onFocusLostToExternalApp = { [weak self] in
            self?.hidePanel(restoreFocus: false)
        }
        self.bubbleController.onEditOutcome = { [weak self] saved in
            guard let self else { return }
            let key = saved ? "save_successful" : "save_failed"
            let title = self.store.localeStore.t(key)
            if let notificationStore = self.notificationStore {
                notificationStore.pushLocal(
                    title: title,
                    messageType: saved ? .success : .error
                )
            } else {
                self.store.bannerMessage = title
            }
        }
        self.store.onRequestHideForExternalOpen = { [weak self] in
            self?.hidePanel(restoreFocus: false)
        }
        self.store.onPushNotification = { [weak self] title, messageType in
            guard let self else { return }
            if let notificationStore = self.notificationStore {
                notificationStore.pushLocal(title: title, messageType: messageType)
            } else {
                self.store.bannerMessage = title
            }
        }
        self.systemThemeObserver = DistributedNotificationCenter.default().addObserver(
            forName: Notification.Name("AppleInterfaceThemeChangedNotification"),
            object: nil,
            queue: .main
        ) { [weak self] _ in
            Task { @MainActor [weak self] in
                SystemAppearanceObserver.shared.refresh()
                guard let self, self.store.themeMode == .system else { return }
                self.applyPanelBackdrop()
            }
        }
        self.systemAppearanceCancellable = SystemAppearanceObserver.shared.$isSystemDark
            .dropFirst()
            .removeDuplicates()
            .sink { [weak self] _ in
                guard let self, self.store.themeMode == .system else { return }
                self.applyPanelBackdrop()
            }
    }

    deinit {
        idleTeardownTask?.cancel()
        if let observer = systemThemeObserver {
            DistributedNotificationCenter.default().removeObserver(observer)
        }
    }

    public var isKeyWindow: Bool {
        panel?.isKeyWindow ?? false
    }

    /// Closes an open type-filter popup while keeping the search window open (matching Kotlin
    /// `DesktopShortKeysAction.hideWindow`: one Esc, one layer).
    @discardableResult
    public func dismissTypeMenuIfOpen() -> Bool {
        guard isVisible, store.isTypeMenuOpen else {
            return false
        }
        dismissTypeFilterMenu(restoreZone: true)
        return true
    }

    /// Closes an active overlay (bubble editor, inline title/tag edit, or detail sheet) while
    /// keeping the search window open.
    @discardableResult
    public func dismissActiveOverlayIfOpen() -> Bool {
        guard isVisible else { return false }
        if bubbleController.isVisible {
            closeBubbleEditor(restoreSearchFocus: true)
            return true
        }
        if store.editingCardTitlePasteId != nil {
            store.editingCardTitlePasteId = nil
            return true
        }
        if store.isEditingTag {
            store.cancelTagEditing(restorePasteListFocus: true)
            return true
        }
        if store.activeColorEdit != nil {
            store.closeColorPicker()
            return true
        }
        if store.activeDetail != nil {
            store.closeDetail()
            return true
        }
        return false
    }

    public var enableSearchWindowAnimation: Bool = true
    public static let slideInDurationSeconds: TimeInterval = 0.15

    public func updateSearchWindowAnimation(_ enabled: Bool) {
        enableSearchWindowAnimation = enabled
    }

    /// Computes the initial frame used when opening the Search Window: shifted below the bottom
    /// edge by `targetFrame.height` when slide-in animation is enabled and Reduce Motion is off,
    /// or snapped directly to `targetFrame` when animation is disabled or when starting below the
    /// active display would overlap another visible display (e.g. vertically stacked monitors,
    /// Kotlin `#5384`).
    public static func slideInStartFrame(
        for targetFrame: NSRect,
        enableAnimation: Bool,
        reduceMotion: Bool,
        otherScreenFrames: [NSRect] = []
    ) -> NSRect {
        guard enableAnimation && !reduceMotion else {
            return targetFrame
        }
        let proposed = NSRect(
            x: targetFrame.origin.x,
            y: targetFrame.origin.y - targetFrame.height,
            width: targetFrame.width,
            height: targetFrame.height
        )
        let overlapsOtherDisplay = otherScreenFrames.contains { otherFrame in
            let overlap = otherFrame.intersection(proposed)
            return !overlap.isNull && overlap.width > 0 && overlap.height > 0
        }
        if overlapsOtherDisplay {
            return targetFrame
        }
        return proposed
    }

    public func togglePanel() {
        if isVisible {
            hidePanel(restoreFocus: true)
        } else {
            showPanel()
        }
    }

    public func showPanel() {
        guard let host = lifecycle.activeHost else {
            fallbackHUD.show(message: store.localeStore.t("crosspaste_still_starting"))
            return
        }

        cancelIdleTeardown()
        isShowingHeightPreview = false
        let panel = ensurePanel()
        let wasVisible = panel.isVisible
        if !wasVisible {
            // Reopening the Search Window interrupts any still-pending items from an earlier
            // sequential multi-paste batch so background pastes cannot overwrite the clipboard
            // or block a new paste submission.
            pasteController.cancelPendingSequence()
            capturePreviousApplication()
        }

        store.resetSearch()
        store.activateSubscription(host: host)

        focusToken &+= 1
        rebuildContentView()
        applyPanelBackdrop()

        let shouldAnimateSlideIn = !wasVisible
            && enableSearchWindowAnimation
            && !NSWorkspace.shared.accessibilityDisplayShouldReduceMotion
        let targetFrame = positionPanelAtBottomOfActiveScreen(
            height: store.searchWindowHeight,
            prepareSlideIn: shouldAnimateSlideIn
        )

        panel.orderFrontRegardless()
        panel.makeKey()
        if shouldAnimateSlideIn, let targetFrame, panel.frame != targetFrame {
            NSAnimationContext.runAnimationGroup { context in
                context.duration = Self.slideInDurationSeconds
                context.timingFunction = CAMediaTimingFunction(name: .easeOut)
                panel.animator().setFrame(targetFrame, display: true)
            }
        }
        if store.focusedZone != .searchInput {
            panel.makeFirstResponder(nil)
        }
        installOutsideClickMonitor()
        installLocalKeyMonitors()
    }

    public func hidePanel(restoreFocus: Bool) {
        isShowingHeightPreview = false
        closeBubbleEditor(restoreSearchFocus: false)
        dismissTypeFilterMenu(restoreZone: false)
        removeOutsideClickMonitor()
        removeLocalKeyMonitors()
        store.deactivateSubscription()
        if let panel {
            lastPanelFrame = panel.frame
            panel.orderOut(nil)
        }
        scheduleIdleTeardown()

        let targetApp = previousApp
        previousApp = nil
        if restoreFocus, let targetApp, !targetApp.isTerminated {
            targetApp.activate(options: [])
        }
    }

    /// Immediately tears down the hidden search panel, its SwiftUI hosting tree, liquid-glass
    /// backdrop, rendered card models, and transient media caches when idle.
    public func teardownIdleResourcesIfHidden() {
        idleTeardownTask?.cancel()
        idleTeardownTask = nil
        guard !isShowingHeightPreview, !bubbleController.isVisible else { return }
        if let panel {
            guard !panel.isVisible, panel.attachedSheet == nil else { return }
            lastPanelFrame = panel.frame
            hostingView?.removeFromSuperview()
            hostingView = nil
            panel.removeBackdrop()
            panel.delegate = nil
            panel.contentView = nil
            panel.orderOut(nil)
            panel.close()
            self.panel = nil
        } else {
            hostingView?.removeFromSuperview()
            hostingView = nil
        }
        cardCenterXResolver = nil
        bubbleController.teardownIdleWindow()
        store.releaseIdleItems()
        ImageCache.shared.trimTransientCaches()
        RichTextPreviewCache.shared.trim()
        FileIconCache.shared.trim()
        VideoThumbnailCache.shared.trim()
        ImageMetadataCache.shared.trim()
        FileCardMetadataCache.shared.trim()
        UrlMiddleEllipsisFormatter.shared.trim()
        IconColorExtractor.shared.trim()
        lifecycle.activeHost?.releaseIdleMemory()
        MemoryPressureReleaser.relieveIdleMemory()
    }

    private func scheduleIdleTeardown() {
        idleTeardownTask?.cancel()
        let delay = idleTeardownDelaySeconds
        idleTeardownTask = Task { @MainActor [weak self] in
            if delay > 0 {
                let ns = UInt64((delay * 1_000_000_000.0).rounded())
                try? await Task.sleep(nanoseconds: ns)
            }
            guard !Task.isCancelled else { return }
            self?.teardownIdleResourcesIfHidden()
        }
    }

    private func cancelIdleTeardown() {
        idleTeardownTask?.cancel()
        idleTeardownTask = nil
    }

    private func ensurePanel() -> CrossPastePanel {
        if let existing = panel {
            return existing
        }
        let created = CrossPastePanel(contentRect: lastPanelFrame)
        created.delegate = self
        panel = created
        return created
    }

    public func openBubbleEditor(pasteId: Int64, itemCenterX: CGFloat? = nil) {
        guard let host = lifecycle.activeHost, let panel, panel.isVisible else { return }
        dismissTypeFilterMenu(restoreZone: false)
        store.showTop9Badges = false
        activeBubblePasteId = pasteId
        rebuildContentView()
        let centerX = itemCenterX ?? cardCenterXResolver?(pasteId)
        bubbleController.show(
            pasteId: pasteId,
            itemCenterX: centerX,
            searchPanel: panel,
            host: host,
            themeMode: store.themeMode,
            fontFamily: store.uiFontFamily
        )
    }

    public func closeBubbleEditor(restoreSearchFocus: Bool = true) {
        activeBubblePasteId = nil
        bubbleController.hide(restoreSearchFocus: restoreSearchFocus)
    }

    public func updateUIFontFamily(_ family: String?) {
        bubbleController.updateAppearance(themeMode: store.themeMode, fontFamily: family)
    }

    /// Shows the bottom search window non-activating at `height` while the user drags the
    /// Appearance -> Search Window Height slider (1:1 with Kotlin `showSearchWindowPreview`).
    public func showHeightPreview(height: CGFloat) {
        cancelIdleTeardown()
        let clamped = SearchWindowMetrics.clampHeight(height)
        isShowingHeightPreview = true
        let panel = ensurePanel()
        if let host = lifecycle.activeHost, !panel.isVisible {
            store.activateSubscription(host: host)
        }
        // Apply preview height AFTER `activateSubscription` so the subscription's initial read
        // of the persisted height never overwrites the dragged preview height.
        store.updateSearchWindowHeight(clamped)
        rebuildContentView()
        applyPanelBackdrop()
        positionPanelAtBottomOfActiveScreen(height: clamped)
        panel.orderFrontRegardless()
    }

    /// Dismisses a live height preview and restores the persisted search window height.
    public func hideHeightPreview(restoringHeight height: CGFloat) {
        let clamped = SearchWindowMetrics.clampHeight(height)
        store.updateSearchWindowHeight(clamped)
        guard isShowingHeightPreview else { return }
        isShowingHeightPreview = false
        store.deactivateSubscription()
        if let panel {
            lastPanelFrame = panel.frame
            panel.orderOut(nil)
        }
        scheduleIdleTeardown()
    }

    public func updateConfiguredHeight(_ height: CGFloat) {
        guard !isShowingHeightPreview else { return }
        let clamped = SearchWindowMetrics.clampHeight(height)
        store.updateSearchWindowHeight(clamped)
        if isVisible {
            positionPanelAtBottomOfActiveScreen(height: clamped)
        }
    }

    public func updateThemeMode(_ mode: ThemeMode) {
        store.updateThemeMode(mode)
        applyPanelBackdrop()
    }

    public func updateShowTutorialButton(_ visible: Bool) {
        guard showTutorialButton != visible else { return }
        showTutorialButton = visible
        if panel != nil {
            rebuildContentView()
        }
    }

    private func applyPanelBackdrop() {
        let isDark = Self.resolveIsDark(themeMode: store.themeMode)
        panel?.applyAcrylicBackdrop(isDark: isDark)
        typeFilterMenuPresenter.updateAppearance(isDark: isDark)
        bubbleController.updateAppearance(themeMode: store.themeMode, fontFamily: store.uiFontFamily)
    }

    public func windowDidResignKey(_ notification: Notification) {
        guard let panel, !suppressAutoHideForPerf else { return }
        // Don't dismiss the panel when its own sheet (detail preview) or modal bubble editor is active.
        if panel.attachedSheet != nil || bubbleController.isVisible {
            return
        }
        // Let the status bar item's click handler perform a single deterministic toggle instead
        // of hiding on resign-key and immediately reopening on mouse-up.
        if let statusFrame = statusItemScreenFrameProvider?(),
           statusFrame.contains(NSEvent.mouseLocation)
        {
            return
        }
        if panel.isVisible {
            hidePanel(restoreFocus: false)
        }
    }

    public func windowDidEndSheet(_ notification: Notification) {
        guard let panel, !panel.isVisible, !isShowingHeightPreview, !bubbleController.isVisible else {
            return
        }
        scheduleIdleTeardown()
    }

    private func capturePreviousApplication() {
        let myPid = ProcessInfo.processInfo.processIdentifier
        if let frontmost = NSWorkspace.shared.frontmostApplication,
           frontmost.processIdentifier != myPid
        {
            previousApp = frontmost
        }
    }

    @discardableResult
    public func applyBottomDockedFrame(
        screenFrame: NSRect,
        height: CGFloat,
        prepareSlideIn: Bool = false,
        otherScreenFrames: [NSRect] = []
    ) -> NSRect {
        let targetFrame = SearchWindowMetrics.bottomDockedFrame(
            screenFrame: screenFrame,
            searchWindowHeight: height
        )
        lastPanelFrame = targetFrame
        let panel = ensurePanel()
        let initialFrame = Self.slideInStartFrame(
            for: targetFrame,
            enableAnimation: prepareSlideIn,
            reduceMotion: false,
            otherScreenFrames: otherScreenFrames
        )
        let willSlide = initialFrame != targetFrame
        panel.setFrame(initialFrame, display: !willSlide)
        if let contentView = panel.contentView {
            contentView.frame = NSRect(origin: .zero, size: targetFrame.size)
        }
        if let hostingView {
            hostingView.frame = NSRect(origin: .zero, size: targetFrame.size)
        }
        if bubbleController.isVisible {
            let centerX = activeBubblePasteId.flatMap { cardCenterXResolver?($0) }
            bubbleController.updateAnchor(searchFrame: targetFrame, itemCenterX: centerX)
        }
        return targetFrame
    }

    @discardableResult
    private func positionPanelAtBottomOfActiveScreen(
        height: CGFloat,
        prepareSlideIn: Bool = false
    ) -> NSRect? {
        let screens = NSScreen.screens
        let mouseLocation = NSEvent.mouseLocation
        let screen = screens.first(where: { NSMouseInRect(mouseLocation, $0.frame, false) })
            ?? NSScreen.main
            ?? screens.first
        guard let activeScreen = screen else { return nil }
        let otherScreenFrames = screens
            .filter { $0 !== activeScreen }
            .map(\.frame)

        return applyBottomDockedFrame(
            screenFrame: activeScreen.frame,
            height: height,
            prepareSlideIn: prepareSlideIn,
            otherScreenFrames: otherScreenFrames
        )
    }

    private func rebuildContentView() {
        let rootView = HistoryPanelView(
            store: store,
            notificationStore: notificationStore,
            pluginsStore: pluginsStore,
            focusToken: focusToken,
            previousAppName: previousApp?.localizedName,
            isBubbleOpen: activeBubblePasteId != nil,
            showTutorialButton: showTutorialButton,
            onSelectPaste: { [weak self] pasteId, mode in
                self?.handlePasteSelection(pasteIds: [pasteId], mode: mode)
            },
            onPasteSelected: { [weak self] pasteIds, mode in
                self?.handlePasteSelection(pasteIds: pasteIds, mode: mode)
            },
            onOpenTutorial: { [weak self] in
                self?.onOpenTutorial?()
            },
            onClose: { [weak self] in
                self?.hidePanel(restoreFocus: true)
            },
            onOpenSettings: { [weak self] in
                self?.handleOpenSettings()
            },
            onOpenTypeMenu: { [weak self] frame in
                self?.presentTypeFilterMenu(searchFieldFrame: frame)
            },
            onSearchFieldFrameChange: { [weak self] frame in
                self?.latestSearchFieldFrame = frame
            },
            onEditPaste: { [weak self] pasteId, centerX in
                self?.openBubbleEditor(pasteId: pasteId, itemCenterX: centerX)
            },
            onRegisterCardCenterXResolver: { [weak self] resolver in
                self?.cardCenterXResolver = resolver
            },
            onBubbleItemsChanged: { [weak self] in
                guard let self, self.bubbleController.isVisible, let pasteId = self.activeBubblePasteId else {
                    return
                }
                if let updatedCenterX = self.cardCenterXResolver?(pasteId) {
                    self.bubbleController.updateAnchor(
                        searchFrame: self.panelFrame,
                        itemCenterX: updatedCenterX
                    )
                } else if !self.store.items.contains(where: { $0.id == pasteId }) {
                    self.closeBubbleEditor(restoreSearchFocus: true)
                }
            },
            onRequestBubbleAttention: { [weak self] in
                self?.bubbleController.requestAttention()
            }
        )

        if let hostingView {
            hostingView.rootView = rootView
        } else {
            let panel = ensurePanel()
            let hosting = NSHostingView(rootView: rootView)
            // Keep the controller in sole command of the window frame so SwiftUI intrinsic sizing
            // never shifts or resizes the bottom-docked panel.
            hosting.sizingOptions = []
            panel.installHostedView(hosting)
            hostingView = hosting
        }
    }

    private func handleOpenSettings() {
        hidePanel(restoreFocus: false)
        onOpenSettings?()
    }

    private func presentTypeFilterMenu(searchFieldFrame: CGRect?) {
        guard let panel else { return }
        if typeFilterMenuPresenter.isPresented {
            dismissTypeFilterMenu(restoreZone: true)
            return
        }
        let frame = searchFieldFrame ?? latestSearchFieldFrame
        zoneBeforeTypeMenu = store.focusedZone
        store.showTop9Badges = false
        store.openTypeMenu()
        let isDark = Self.resolveIsDark(themeMode: store.themeMode)
        typeFilterMenuPresenter.present(
            store: store,
            searchFieldFrame: frame,
            in: panel,
            isDark: isDark,
            onSelect: { [weak self] kind in
                self?.store.selectKind(kind)
            },
            onDismiss: { [weak self] in
                self?.dismissTypeFilterMenu(restoreZone: true)
            }
        )
    }

    private func dismissTypeFilterMenu(restoreZone: Bool) {
        typeFilterMenuPresenter.dismiss(notify: false)
        if store.isTypeMenuOpen {
            store.closeTypeMenu()
            if restoreZone {
                store.focusZone(zoneBeforeTypeMenu)
            }
        }
    }

    private func handlePasteSelection(pasteIds: [Int64], mode: PasteWriteMode) {
        guard store.isSnapshotCurrent, !pasteIds.isEmpty, let host = lifecycle.activeHost else { return }
        let targetApp = previousApp
        let shortcut = pasteShortcutProvider?()
            ?? (keyCode: CGKeyCode(kVK_ANSI_V), flags: .maskCommand, display: "⌘V")

        let started = pasteController.performSequentialPaste(
            pasteIds: pasteIds,
            mode: mode,
            host: host,
            onBeforeFocusRestore: { [weak self] in
                self?.store.clearSelectionAfterPaste()
                self?.hidePanel(restoreFocus: false)
            },
            restoreFocus: {
                guard let targetApp, !targetApp.isTerminated else { return false }
                if NSWorkspace.shared.frontmostApplication?.processIdentifier == targetApp.processIdentifier {
                    return true
                }
                return targetApp.activate(options: [])
            },
            isTargetFrontmost: {
                guard let targetApp, !targetApp.isTerminated else { return false }
                return NSWorkspace.shared.frontmostApplication?.processIdentifier == targetApp.processIdentifier
            },
            onComplete: { [weak self] result in
                guard let self else { return }
                switch result {
                case .pastedAutomatically:
                    break
                case .copiedManualPasteRequired:
                    let message = self.store.localeStore.t(
                        "paste_manually_required",
                        ["shortcut": shortcut.display]
                    )
                    self.fallbackHUD.show(message: message)
                case let .failed(message):
                    self.store.bannerMessage = message
                    self.fallbackHUD.show(message: message)
                }
            },
            updateCreateTime: true,
            pasteSpec: (keyCode: shortcut.keyCode, flags: shortcut.flags),
            targetBundleIdentifier: targetApp?.bundleIdentifier,
            onBeforeSendKeystroke: { [weak self] in
                self?.onBeforeSendPasteKeystroke?()
            }
        )
        if !started {
            let displayMessage = "Paste already in progress…"
            store.bannerMessage = displayMessage
            fallbackHUD.show(message: displayMessage)
        }
    }

    private func installLocalKeyMonitors() {
        removeLocalKeyMonitors()

        localFlagsMonitor = NSEvent.addLocalMonitorForEvents(matching: .flagsChanged) { [weak self] event in
            Task { @MainActor [weak self] in
                guard let self, let panel = self.panel, panel.isVisible else { return }
                let showBadges = PanelKeyShortcutRouter.shouldShowTop9Badges(modifierFlags: event.modifierFlags)
                    && !self.store.isTypeMenuOpen
                    && !self.bubbleController.isVisible
                    && panel.attachedSheet == nil
                    && panel.isKeyWindow
                if self.store.showTop9Badges != showBadges {
                    self.store.showTop9Badges = showBadges
                }
            }
            return event
        }

        localKeyMonitor = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { [weak self] event in
            guard let self, let panel = self.panel, panel.isVisible else { return event }
            if self.bubbleController.isVisible {
                if event.window === panel {
                    if event.keyCode == 53 {
                        self.closeBubbleEditor(restoreSearchFocus: true)
                    } else {
                        self.bubbleController.requestAttention()
                    }
                    return nil
                }
                return event
            }
            guard event.window === panel else { return event }
            guard panel.attachedSheet == nil, panel.isKeyWindow else { return event }

            let activeTextView = panel.firstResponder as? NSTextView
            let isEditingText = activeTextView != nil
            let hasMarkedText = activeTextView?.hasMarkedText() ?? false

            // Never interfere with active IME composition.
            if hasMarkedText {
                return event
            }

            // While editing a card title inline, let the text field handle keys except Esc.
            if self.store.editingCardTitlePasteId != nil {
                if event.keyCode == 53 {
                    self.store.editingCardTitlePasteId = nil
                    return nil
                }
                return event
            }

            // While creating or renaming a tag inline, let the inline text field handle keys except Esc.
            if self.store.isEditingTag {
                if event.keyCode == 53 {
                    self.store.cancelTagEditing(restorePasteListFocus: true)
                    return nil
                }
                return event
            }

            // Global Escape priority: close type menu -> close detail -> dismiss search window.
            if event.keyCode == 53 {
                if self.store.isTypeMenuOpen {
                    self.dismissTypeFilterMenu(restoreZone: true)
                    return nil
                }
                if self.store.activeColorEdit != nil {
                    self.store.closeColorPicker()
                    return nil
                }
                if self.store.activeDetail != nil {
                    self.store.closeDetail()
                    return nil
                }
                if self.isEscapeHideEnabled() {
                    self.hidePanel(restoreFocus: true)
                    return nil
                }
                return event
            }

            // 1) Panel-level global shortcuts (Ctrl+1..9, Ctrl+N/P, Cmd+Y, Cmd+Backspace).
            // Disabled while the type-filter menu is open so keys cannot act on cards behind it.
            if !self.store.isTypeMenuOpen,
               let action = PanelKeyShortcutRouter.route(
                modifierFlags: event.modifierFlags,
                keyCode: event.keyCode,
                charactersIgnoringModifiers: event.charactersIgnoringModifiers,
                isEditingText: isEditingText,
                hasMarkedText: hasMarkedText,
                hasAttachedSheet: false,
                isPanelKeyWindow: true
            ) {
                switch action {
                case let .quickPaste(index):
                    guard index < self.store.items.count else { return event }
                    let pasteId = self.store.items[index].id
                    self.handlePasteSelection(pasteIds: [pasteId], mode: .default)
                    return nil
                case .selectNext:
                    self.store.moveSelection(delta: 1)
                    return nil
                case .selectPrev:
                    self.store.moveSelection(delta: -1)
                    return nil
                case .openDetail:
                    guard let selected = self.store.selectedCard else { return event }
                    self.store.openDetail(pasteId: selected.id)
                    return nil
                case .deleteSelected:
                    guard let selected = self.store.selectedCard else { return event }
                    self.store.deletePaste(pasteId: selected.id)
                    return nil
                }
            }

            // 2) 5-zone keyboard navigation matching Kotlin SearchWindowKeys.kt.
            let stroke = Self.makeSearchKeyStroke(from: event)
            let isSearchCaretAtEnd: Bool
            let isSearchEmpty: Bool
            if let activeTextView {
                let range = activeTextView.selectedRange()
                let length = (activeTextView.string as NSString).length
                let isComposing = activeTextView.hasMarkedText()
                isSearchCaretAtEnd = range.length == 0 && range.location == length && !isComposing
                isSearchEmpty = length == 0 && !isComposing
            } else {
                isSearchCaretAtEnd = self.store.isSearchCaretAtEnd
                isSearchEmpty = self.store.searchText.isEmpty
            }
            let state = SearchKeyState(
                zone: self.store.focusedZone,
                isSearchCaretAtEnd: isSearchCaretAtEnd,
                isSearchEmpty: isSearchEmpty,
                isTypeMenuOpen: self.store.isTypeMenuOpen,
                isRightToLeft: self.store.localeStore.snapshot.layoutDirection == .rightToLeft
            )

            if let previewAction = SearchWindowKeyRouter.resolve(phase: .preview, state: state, stroke: stroke) {
                self.executeNavigationAction(previewAction, shiftPressed: stroke.isShiftPressed)
                return nil
            }

            if self.store.focusedZone == .pasteList,
               let bubbleAction = SearchWindowKeyRouter.resolve(phase: .bubble, state: state, stroke: stroke)
            {
                self.executeNavigationAction(bubbleAction, shiftPressed: stroke.isShiftPressed)
                return nil
            }

            return event
        }

        // Translate vertical mouse-wheel events (with display-synced smooth easing) and vertical
        // two-finger trackpad swipes (with per-gesture axis locking) over horizontal-only scroll
        // views into horizontal scrolling while passing horizontal trackpad swipes straight to
        // AppKit's native `NSScrollView`.
        localScrollMonitor = NSEvent.addLocalMonitorForEvents(matching: .scrollWheel) { [weak self] event in
            guard let self,
                  let panel = self.panel,
                  panel.isVisible,
                  !self.bubbleController.isVisible,
                  panel.attachedSheet == nil,
                  event.window === panel,
                  let contentView = panel.contentView,
                  let hitView = contentView.hitTest(event.locationInWindow),
                  let scrollView = Self.enclosingHorizontalScrollView(for: hitView),
                  let documentView = scrollView.documentView
            else {
                return event
            }

            let clipView = scrollView.contentView
            let maxX = max(0, documentView.bounds.width - clipView.bounds.width)
            guard maxX > 0 else { return event }

            let decision = self.wheelScrollTranslator.decide(
                deltaX: event.scrollingDeltaX,
                deltaY: event.scrollingDeltaY,
                hasPreciseDeltas: event.hasPreciseScrollingDeltas,
                phase: event.phase,
                momentumPhase: event.momentumPhase,
                reduceMotion: NSWorkspace.shared.accessibilityDisplayShouldReduceMotion
            )

            switch decision {
            case .passThrough:
                self.smoothWheelAnimator.stop()
                return event
            case let .scrollImmediately(deltaX):
                self.smoothWheelAnimator.stop()
                if deltaX != 0 {
                    let nextX = min(max(0, clipView.bounds.origin.x + deltaX), maxX)
                    clipView.scroll(to: NSPoint(x: nextX, y: clipView.bounds.origin.y))
                    scrollView.reflectScrolledClipView(clipView)
                }
                return nil
            case let .scrollSmoothly(deltaX):
                self.smoothWheelAnimator.addDelta(deltaX, to: scrollView)
                return nil
            }
        }
    }

    private static func makeSearchKeyStroke(from event: NSEvent) -> SearchKeyStroke {
        let mods = event.modifierFlags.intersection(PanelKeyShortcutRouter.relevantModifiers)
        let key: SearchKeyCode
        switch event.keyCode {
        case 48: key = .tab
        case 36, 76: key = .enter
        case 49: key = .space
        case 123: key = .left
        case 124: key = .right
        case 125: key = .down
        case 126: key = .up
        case 53: key = .escape
        default:
            switch event.charactersIgnoringModifiers?.lowercased() {
            case "n": key = .letterN
            case "p": key = .letterP
            default: key = .other
            }
        }
        return SearchKeyStroke(
            key: key,
            isCtrlPressed: mods.contains(.control),
            isShiftPressed: mods.contains(.shift),
            isAltPressed: mods.contains(.option),
            isMetaPressed: mods.contains(.command)
        )
    }

    private func executeNavigationAction(_ action: SearchWindowKeyAction, shiftPressed: Bool = false) {
        switch action {
        case .paste:
            let selectedIds = store.selectedCards.map(\.id)
            guard !selectedIds.isEmpty else { return }
            handlePasteSelection(pasteIds: selectedIds, mode: shiftPressed ? .primaryOnly : .default)
        case .selectPrev:
            smoothWheelAnimator.stop()
            store.moveSelection(delta: -1)
        case .selectNext:
            smoothWheelAnimator.stop()
            store.moveSelection(delta: 1)
        case .openTypeMenu:
            presentTypeFilterMenu(searchFieldFrame: nil)
        case .highlightPrevType:
            store.moveHighlightedType(delta: -1)
        case .highlightNextType:
            store.moveHighlightedType(delta: 1)
        case .confirmType:
            store.confirmHighlightedType()
            dismissTypeFilterMenu(restoreZone: true)
        case .highlightPrevTag:
            store.moveHighlightedTag(delta: -1)
        case .highlightNextTag:
            store.moveHighlightedTag(delta: 1)
        case .activateTag:
            store.activateHighlightedTag()
        case .openSettings:
            handleOpenSettings()
        case .focusSearchInput:
            dismissTypeFilterMenu(restoreZone: false)
            store.focusZone(.searchInput)
        case .focusTypeFilter:
            dismissTypeFilterMenu(restoreZone: false)
            store.focusZone(.typeFilter)
        case .focusTagBar:
            dismissTypeFilterMenu(restoreZone: false)
            store.focusZone(.tagBar, tagBarAtEnd: false)
        case .focusTagBarEnd:
            dismissTypeFilterMenu(restoreZone: false)
            store.focusZone(.tagBar, tagBarAtEnd: true)
        case .focusSettings:
            dismissTypeFilterMenu(restoreZone: false)
            store.focusZone(.settings)
        case .focusPasteList:
            dismissTypeFilterMenu(restoreZone: false)
            store.focusZone(.pasteList)
        case .consume:
            break
        }
    }

    private static func enclosingHorizontalScrollView(for view: NSView) -> NSScrollView? {
        var cursor: NSView? = view
        while let current = cursor {
            if let scrollView = current as? NSScrollView,
               let doc = scrollView.documentView
            {
                let clip = scrollView.contentView.bounds
                let hasHorizontalOverflow = doc.bounds.width > clip.width + 1
                let hasVerticalOverflow = doc.bounds.height > clip.height + 1
                if hasHorizontalOverflow && !hasVerticalOverflow {
                    return scrollView
                }
            }
            cursor = current.superview
        }
        return nil
    }

    private func removeLocalKeyMonitors() {
        if let monitor = localKeyMonitor {
            NSEvent.removeMonitor(monitor)
            localKeyMonitor = nil
        }
        if let monitor = localFlagsMonitor {
            NSEvent.removeMonitor(monitor)
            localFlagsMonitor = nil
        }
        if let monitor = localScrollMonitor {
            NSEvent.removeMonitor(monitor)
            localScrollMonitor = nil
        }
        smoothWheelAnimator.stop()
        wheelScrollTranslator.reset()
    }

    private func installOutsideClickMonitor() {
        removeOutsideClickMonitor()
        outsideClickMonitor = NSEvent.addGlobalMonitorForEvents(matching: [.leftMouseDown, .rightMouseDown]) { [weak self] _ in
            Task { @MainActor [weak self] in
                guard let self, !self.suppressAutoHideForPerf, let panel = self.panel, panel.isVisible, panel.attachedSheet == nil else { return }
                let clickLocation = NSEvent.mouseLocation
                let insidePanel = panel.frame.contains(clickLocation)
                let insideBubble = self.bubbleController.isVisible && self.bubbleController.panelFrame.contains(clickLocation)
                let insideTypeMenu = self.typeFilterMenuPresenter.presentedFrame?.contains(clickLocation) ?? false
                let insideStatusItem = self.statusItemScreenFrameProvider?()?.contains(clickLocation) ?? false
                if !insidePanel && !insideBubble && !insideTypeMenu && !insideStatusItem {
                    self.hidePanel(restoreFocus: false)
                }
            }
        }
    }

    private func removeOutsideClickMonitor() {
        if let monitor = outsideClickMonitor {
            NSEvent.removeMonitor(monitor)
            outsideClickMonitor = nil
        }
    }
}
