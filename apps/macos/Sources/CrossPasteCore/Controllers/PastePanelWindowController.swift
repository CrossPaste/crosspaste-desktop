import AppKit
import Combine
import CrossPasteFFI
import Foundation
import SwiftUI

/// `NSHostingView` subclass that accepts clicks while CrossPaste is not the active application so
/// single-clicking a row in the non-activating Quick Paste Panel pastes immediately without
/// activating CrossPaste or stealing focus from the target app.
final class NonActivatingHostingView<Content: View>: NSHostingView<Content> {
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool {
        true
    }
}

/// Strictly non-activating borderless floating panel used for the Quick Paste Panel (`300 × 420`).
/// Never becomes key or main window, floats at `popUpMenuWindow` level across spaces, and applies
/// a `12 pt` rounded native glass/blur backdrop matching Kotlin `PastePanelWindow.kt`.
public final class PastePanelListPanel: NSPanel {
    private static let backdropLayerIdentifier = NSUserInterfaceItemIdentifier("PastePanelBackdropLayer")

    private let backdropContainer: NSView
    public private(set) var appliedBackdropIsDark: Bool?

    public init(contentRect: NSRect) {
        self.backdropContainer = NSView(frame: NSRect(origin: .zero, size: contentRect.size))
        self.backdropContainer.autoresizingMask = [.width, .height]
        self.backdropContainer.wantsLayer = true
        self.backdropContainer.layer?.backgroundColor = NSColor.clear.cgColor
        self.backdropContainer.layer?.cornerRadius = PastePanelMetrics.panelCornerRadius
        self.backdropContainer.layer?.masksToBounds = true

        super.init(
            contentRect: contentRect,
            styleMask: [.nonactivatingPanel, .borderless],
            backing: .buffered,
            defer: false
        )
        title = PastePanelMetrics.panelWindowTitle
        isFloatingPanel = true
        level = NSWindow.Level(rawValue: Int(CGWindowLevelForKey(.popUpMenuWindow)))
        isMovableByWindowBackground = false
        hidesOnDeactivate = false
        isReleasedWhenClosed = false
        backgroundColor = .clear
        isOpaque = false
        hasShadow = true
        collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .transient]
        contentView = backdropContainer
    }

    public override var canBecomeKey: Bool { false }
    public override var canBecomeMain: Bool { false }

    public override func constrainFrameRect(_ frameRect: NSRect, to screen: NSScreen?) -> NSRect {
        frameRect
    }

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
                glassView.setValue(PastePanelMetrics.panelCornerRadius, forKey: "cornerRadius")
            }

            glassContainer.addSubview(glassView)
            return glassContainer
        }
        #endif

        let blurView = NSVisualEffectView(frame: bounds)
        blurView.autoresizingMask = [.width, .height]
        blurView.blendingMode = .behindWindow
        blurView.state = .active
        blurView.wantsLayer = true
        blurView.layer?.cornerRadius = PastePanelMetrics.panelCornerRadius
        blurView.layer?.masksToBounds = true
        if let specificMaterial = NSVisualEffectView.Material(rawValue: 26) {
            blurView.material = specificMaterial
        } else {
            blurView.material = .hudWindow
        }
        return blurView
    }
}

/// Strictly non-activating transparent floating panel for the edge-docked round button.
public final class PastePanelButtonPanel: NSPanel {
    public init(contentRect: NSRect) {
        super.init(
            contentRect: contentRect,
            styleMask: [.nonactivatingPanel, .borderless],
            backing: .buffered,
            defer: false
        )
        title = PastePanelMetrics.buttonWindowTitle
        isFloatingPanel = true
        level = NSWindow.Level(rawValue: Int(CGWindowLevelForKey(.popUpMenuWindow)))
        isMovableByWindowBackground = false
        hidesOnDeactivate = false
        isReleasedWhenClosed = false
        backgroundColor = .clear
        isOpaque = false
        hasShadow = false
        collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .transient]
    }

    public override var canBecomeKey: Bool { false }
    public override var canBecomeMain: Bool { false }

    public override func constrainFrameRect(_ frameRect: NSRect, to screen: NSScreen?) -> NSRect {
        frameRect
    }

    /// Re-applies `popUpMenuWindow` level on every show (AppKit may reset level before first
    /// onscreen ordering, matching Kotlin `PastePanelButtonWindow.kt`).
    public func ensurePopUpMenuLevel() {
        level = NSWindow.Level(rawValue: Int(CGWindowLevelForKey(.popUpMenuWindow)))
    }
}

/// Native AppKit interaction overlay placed over `PastePanelButtonView` so:
/// - Primary clicks work on the first click while CrossPaste is inactive (`acceptsFirstMouse`).
/// - Dragging follows global `NSEvent.mouseLocation` so moving the window never chases itself.
/// - Right-click (or Ctrl-click) invokes the native `NSMenu` without activating CrossPaste.
/// - `NSTrackingArea` with `.activeAlways` updates hover opacity even while inactive.
private final class PastePanelButtonInteractionView: NSView {
    var onHoverChanged: ((Bool) -> Void)?
    var onPrimaryClick: (() -> Void)?
    var onSecondaryClick: ((NSPoint, NSView) -> Void)?
    var onMoved: ((NSRect) -> Void)?

    private var trackingAreaRef: NSTrackingArea?
    private var dragStartMouseLocation: NSPoint?
    private var dragStartWindowOrigin: NSPoint?
    private var isDragging = false

    override func acceptsFirstMouse(for event: NSEvent?) -> Bool {
        true
    }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        if let existing = trackingAreaRef {
            removeTrackingArea(existing)
        }
        let area = NSTrackingArea(
            rect: bounds,
            options: [.mouseEnteredAndExited, .activeAlways, .inVisibleRect],
            owner: self,
            userInfo: nil
        )
        addTrackingArea(area)
        trackingAreaRef = area
    }

    override func mouseEntered(with event: NSEvent) {
        onHoverChanged?(true)
    }

    override func mouseExited(with event: NSEvent) {
        onHoverChanged?(false)
    }

    override func rightMouseDown(with event: NSEvent) {
        // Defer menu presentation to `rightMouseUp` / immediate popup to match native macOS menus.
        let point = convert(event.locationInWindow, from: nil)
        onSecondaryClick?(point, self)
    }

    override func mouseDown(with event: NSEvent) {
        if event.modifierFlags.contains(.control) {
            let point = convert(event.locationInWindow, from: nil)
            onSecondaryClick?(point, self)
            return
        }
        guard let window else { return }
        dragStartMouseLocation = NSEvent.mouseLocation
        dragStartWindowOrigin = window.frame.origin
        isDragging = false
    }

    override func mouseDragged(with event: NSEvent) {
        guard let window,
              let startMouse = dragStartMouseLocation,
              let startOrigin = dragStartWindowOrigin
        else {
            return
        }
        let currentMouse = NSEvent.mouseLocation
        let dx = currentMouse.x - startMouse.x
        let dy = currentMouse.y - startMouse.y

        if !isDragging && hypot(dx, dy) > PastePanelMetrics.buttonDragThreshold {
            isDragging = true
        }
        if isDragging {
            let newOrigin = NSPoint(x: startOrigin.x + dx, y: startOrigin.y + dy)
            window.setFrameOrigin(newOrigin)
        }
    }

    override func mouseUp(with event: NSEvent) {
        guard let window else {
            resetDragState()
            return
        }
        let wasDragging = isDragging
        let hadMouseDown = dragStartMouseLocation != nil
        resetDragState()

        guard hadMouseDown else { return }
        if wasDragging {
            onMoved?(window.frame)
        } else {
            onPrimaryClick?()
        }
    }

    private func resetDragState() {
        dragStartMouseLocation = nil
        dragStartWindowOrigin = nil
        isDragging = false
    }
}

/// Coordinates the Floating Paste Panel edge button (`CrossPaste Paste Panel Button`) and the
/// Quick Paste Panel (`CrossPaste Paste Panel`), including session position persistence,
/// screen-unplug fallback, live button resizing, fullscreen suppression polling, and context menu.
@MainActor
public final class PastePanelWindowController: NSObject, NSMenuItemValidation {
    public let store: PastePanelStore
    public let buttonState: PastePanelButtonState

    public var onShowMainWindow: (() -> Void)?
    public var onOpenSettings: (() -> Void)?
    public var onOpenShortcutKeys: (() -> Void)?
    public var onHideButtonRequested: (() -> Void)?
    public var onQuitApplication: (() -> Void)?
    public var isQuitEnabled: (() -> Bool)?

    private let lifecycle: AppLifecycleController
    private let localeStore: LocaleStore
    private let notificationStore: NotificationStore
    private let fullscreenProbe: @Sendable (NSRect, CGFloat) -> Bool
    private let fullscreenPollIntervalNanoseconds: UInt64

    private let buttonPanel: PastePanelButtonPanel
    private let listPanel: PastePanelListPanel
    private let buttonInteractionView: PastePanelButtonInteractionView

    private var buttonEnabled: Bool = false
    private var buttonSuppressedForFullscreen: Bool = false
    private var panelRequestedOpen: Bool = false
    private var rememberedButtonFrame: NSRect?
    private var currentButtonSize: CGFloat = PastePanelMetrics.normalButtonSize

    private var fullscreenPollTask: Task<Void, Never>?
    private var screenChangeObserver: NSObjectProtocol?
    private var systemThemeObserver: NSObjectProtocol?
    private var systemAppearanceCancellable: AnyCancellable?

    public var isButtonVisible: Bool {
        buttonPanel.isVisible
    }

    public var isPanelVisible: Bool {
        listPanel.isVisible
    }

    public var buttonFrame: NSRect {
        buttonPanel.frame
    }

    public var panelFrame: NSRect {
        listPanel.frame
    }

    public var isSuppressedForFullscreen: Bool {
        buttonSuppressedForFullscreen
    }

    public init(
        lifecycle: AppLifecycleController,
        localeStore: LocaleStore,
        notificationStore: NotificationStore,
        permissionChecker: AccessibilityPermissionChecking = SystemAccessibilityChecker(),
        keystrokeDispatcher: PasteKeystrokeDispatching = SystemPasteKeystrokeDispatcher(),
        fullscreenPollIntervalNanoseconds: UInt64 = PastePanelMetrics.fullscreenPollIntervalNanoseconds,
        fullscreenProbe: (@Sendable (NSRect, CGFloat) -> Bool)? = nil
    ) {
        self.lifecycle = lifecycle
        self.localeStore = localeStore
        self.notificationStore = notificationStore
        self.fullscreenPollIntervalNanoseconds = fullscreenPollIntervalNanoseconds
        self.fullscreenProbe = fullscreenProbe ?? { frame, primaryHeight in
            PastePanelMetrics.isFullScreenAppOnDisplay(
                appKitFrame: frame,
                primaryScreenHeight: primaryHeight
            )
        }

        let buttonState = PastePanelButtonState()
        self.buttonState = buttonState
        self.store = PastePanelStore(
            localeStore: localeStore,
            notificationStore: notificationStore,
            permissionChecker: permissionChecker,
            keystrokeDispatcher: keystrokeDispatcher
        )

        let initialButtonFrame = NSRect(
            origin: .zero,
            size: NSSize(width: PastePanelMetrics.normalButtonSize, height: PastePanelMetrics.normalButtonSize)
        )
        self.buttonPanel = PastePanelButtonPanel(contentRect: initialButtonFrame)
        self.listPanel = PastePanelListPanel(
            contentRect: NSRect(origin: .zero, size: PastePanelMetrics.panelSize)
        )
        self.buttonInteractionView = PastePanelButtonInteractionView(
            frame: NSRect(origin: .zero, size: initialButtonFrame.size)
        )

        super.init()

        setupButtonContent()
        setupListContent()
        setupObservers()
    }

    deinit {
        fullscreenPollTask?.cancel()
        if let screenChangeObserver {
            NotificationCenter.default.removeObserver(screenChangeObserver)
        }
        if let systemThemeObserver {
            DistributedNotificationCenter.default().removeObserver(systemThemeObserver)
        }
    }

    /// Synchronizes floating button visibility, size, theme, and font with the latest settings.
    public func applySettings(
        showButton: Bool,
        buttonSize: PastePanelButtonSize,
        themeMode: ThemeMode,
        fontURI: String
    ) {
        let targetSize = PastePanelMetrics.buttonSize(for: buttonSize)
        let fontFamily = CrossPasteFontResolver.familyName(fromURI: fontURI)

        buttonState.themeMode = themeMode
        store.updateThemeMode(themeMode)
        store.updateUIFontFamily(fontFamily)
        applyPanelBackdrop()

        if targetSize != currentButtonSize {
            resizeButton(to: targetSize)
        }

        if showButton != buttonEnabled {
            buttonEnabled = showButton
            if showButton {
                showButtonWindow()
                startFullscreenPolling()
            } else {
                stopFullscreenPolling()
                buttonSuppressedForFullscreen = false
                hideButtonAndPanel()
            }
        }
    }

    /// Applies a new fullscreen suppression state (hides only the button while keeping the setting,
    /// remembered position, and any open Quick Paste Panel untouched, matching Kotlin).
    public func setSuppressedForFullscreen(_ suppressed: Bool) {
        guard buttonEnabled else { return }
        guard buttonSuppressedForFullscreen != suppressed else { return }
        buttonSuppressedForFullscreen = suppressed
        if suppressed {
            buttonPanel.orderOut(nil)
            buttonState.isHovered = false
        } else {
            buttonPanel.ensurePopUpMenuLevel()
            buttonPanel.orderFrontRegardless()
        }
    }

    /// Reveals a floating button that was temporarily hidden over a fullscreen app instead of
    /// toggling the persisted setting off unseen (matching Kotlin `revealPastePanelButton`).
    @discardableResult
    public func revealButtonIfSuppressed() -> Bool {
        guard buttonEnabled, buttonSuppressedForFullscreen else {
            return false
        }
        buttonSuppressedForFullscreen = false
        buttonPanel.ensurePopUpMenuLevel()
        buttonPanel.orderFrontRegardless()
        return true
    }

    public func togglePanel() {
        if panelRequestedOpen {
            hidePanel()
        } else {
            showPanel()
        }
    }

    public func showPanel() {
        guard let host = lifecycle.activeHost else { return }
        panelRequestedOpen = true
        buttonState.isPanelOpen = true

        positionPanelBesideButton()
        applyPanelBackdrop()
        store.onShown(host: host)
        listPanel.level = NSWindow.Level(rawValue: Int(CGWindowLevelForKey(.popUpMenuWindow)))
        listPanel.orderFrontRegardless()
    }

    public func hidePanel() {
        panelRequestedOpen = false
        buttonState.isPanelOpen = false
        store.onHidden()
        if listPanel.isVisible {
            listPanel.orderOut(nil)
        }
    }

    /// Cleanly tears down timers, subscriptions, and both panels during app quit.
    public func shutdown() {
        stopFullscreenPolling()
        buttonEnabled = false
        buttonSuppressedForFullscreen = false
        hideButtonAndPanel()
    }

    // MARK: - Window Setup

    private func setupButtonContent() {
        let container = NSView(frame: NSRect(origin: .zero, size: buttonPanel.frame.size))
        container.autoresizingMask = [.width, .height]
        container.wantsLayer = true
        container.layer?.backgroundColor = NSColor.clear.cgColor

        let buttonHosting = NonActivatingHostingView(
            rootView: PastePanelButtonView(state: buttonState, localeStore: localeStore)
        )
        buttonHosting.sizingOptions = []
        buttonHosting.autoresizingMask = [.width, .height]
        buttonHosting.frame = container.bounds
        buttonHosting.wantsLayer = true
        buttonHosting.layer?.backgroundColor = NSColor.clear.cgColor
        container.addSubview(buttonHosting)

        buttonInteractionView.autoresizingMask = [.width, .height]
        buttonInteractionView.frame = container.bounds
        buttonInteractionView.onHoverChanged = { [weak self] hovering in
            self?.buttonState.isHovered = hovering
        }
        buttonInteractionView.onPrimaryClick = { [weak self] in
            self?.togglePanel()
        }
        buttonInteractionView.onSecondaryClick = { [weak self] localPoint, view in
            self?.presentButtonContextMenu(at: localPoint, in: view)
        }
        buttonInteractionView.onMoved = { [weak self] newFrame in
            self?.handleButtonMoved(to: newFrame)
        }
        container.addSubview(buttonInteractionView)

        buttonPanel.contentView = container
    }

    private func setupListContent() {
        let hosting = NonActivatingHostingView(
            rootView: PastePanelContentView(
                store: store,
                localeStore: localeStore,
                notificationStore: notificationStore
            )
        )
        hosting.sizingOptions = []
        listPanel.installHostedView(hosting)
    }

    private func setupObservers() {
        screenChangeObserver = NotificationCenter.default.addObserver(
            forName: NSApplication.didChangeScreenParametersNotification,
            object: nil,
            queue: .main
        ) { [weak self] _ in
            Task { @MainActor [weak self] in
                self?.handleScreenParametersChanged()
            }
        }

        systemThemeObserver = DistributedNotificationCenter.default().addObserver(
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
        systemAppearanceCancellable = SystemAppearanceObserver.shared.$isSystemDark
            .dropFirst()
            .removeDuplicates()
            .sink { [weak self] _ in
                guard let self, self.store.themeMode == .system else { return }
                self.applyPanelBackdrop()
            }
    }

    // MARK: - Positioning & Resizing

    private func showButtonWindow() {
        let targetFrame = resolveButtonFrameForShow()
        rememberedButtonFrame = targetFrame
        buttonPanel.setFrame(targetFrame, display: true)
        buttonState.buttonSize = targetFrame.width
        buttonPanel.ensurePopUpMenuLevel()
        if !buttonSuppressedForFullscreen {
            buttonPanel.orderFrontRegardless()
        }
    }

    private func hideButtonAndPanel() {
        hidePanel()
        buttonState.isHovered = false
        if buttonPanel.isVisible {
            buttonPanel.orderOut(nil)
        }
    }

    private func resolveButtonFrameForShow() -> NSRect {
        let displays = NSScreen.screens.map(\.frame)
        if let remembered = rememberedButtonFrame,
           PastePanelMetrics.isFrameOnAnyDisplay(remembered, displayFrames: displays)
        {
            if abs(remembered.width - currentButtonSize) > 0.5 {
                return PastePanelMetrics.resizedButtonFrame(from: remembered, newSize: currentButtonSize)
            }
            return remembered
        }
        let usable = activeUsableScreenFrame()
        return PastePanelMetrics.defaultButtonFrame(in: usable, size: currentButtonSize)
    }

    private func resizeButton(to newSize: CGFloat) {
        currentButtonSize = newSize
        buttonState.buttonSize = newSize

        let baseFrame = rememberedButtonFrame ?? buttonPanel.frame
        let resized = PastePanelMetrics.resizedButtonFrame(from: baseFrame, newSize: newSize)
        if rememberedButtonFrame != nil {
            rememberedButtonFrame = resized
        }
        buttonPanel.setFrame(resized, display: true)

        if panelRequestedOpen {
            positionPanelBesideButton()
        }
    }

    private func handleButtonMoved(to newFrame: NSRect) {
        rememberedButtonFrame = newFrame
        if panelRequestedOpen {
            positionPanelBesideButton()
        }
    }

    private func handleScreenParametersChanged() {
        guard buttonEnabled else { return }
        let displays = NSScreen.screens.map(\.frame)
        if let remembered = rememberedButtonFrame,
           !PastePanelMetrics.isFrameOnAnyDisplay(remembered, displayFrames: displays)
        {
            let reset = PastePanelMetrics.defaultButtonFrame(
                in: activeUsableScreenFrame(),
                size: currentButtonSize
            )
            rememberedButtonFrame = reset
            buttonPanel.setFrame(reset, display: true)
            if panelRequestedOpen {
                positionPanelBesideButton()
            }
        }
    }

    private func positionPanelBesideButton() {
        let effectiveButton: NSRect
        if let remembered = rememberedButtonFrame,
           PastePanelMetrics.isFrameOnAnyDisplay(remembered, displayFrames: NSScreen.screens.map(\.frame))
        {
            effectiveButton = remembered
        } else {
            effectiveButton = PastePanelMetrics.defaultButtonFrame(
                in: activeUsableScreenFrame(),
                size: currentButtonSize
            )
        }

        let hostScreen = PastePanelMetrics.screenContaining(frame: effectiveButton, screens: NSScreen.screens)
            ?? NSScreen.main
            ?? NSScreen.screens.first
        let usable = hostScreen?.visibleFrame ?? NSRect(x: 0, y: 0, width: 1440, height: 900)
        let targetFrame = PastePanelMetrics.panelFrameBeside(
            buttonFrame: effectiveButton,
            usableFrame: usable
        )
        listPanel.setFrame(targetFrame, display: true)
    }

    private func activeUsableScreenFrame() -> NSRect {
        let mouse = NSEvent.mouseLocation
        let screen = NSScreen.screens.first(where: { NSMouseInRect(mouse, $0.frame, false) })
            ?? NSScreen.main
            ?? NSScreen.screens.first
        return screen?.visibleFrame ?? NSRect(x: 0, y: 0, width: 1440, height: 900)
    }

    private func applyPanelBackdrop() {
        let isDark = FloatingPanelController.resolveIsDark(themeMode: store.themeMode)
        listPanel.applyAcrylicBackdrop(isDark: isDark)
    }

    // MARK: - Fullscreen Polling

    private func startFullscreenPolling() {
        stopFullscreenPolling()
        let intervalNs = fullscreenPollIntervalNanoseconds
        let probe = fullscreenProbe

        fullscreenPollTask = Task { [weak self] in
            while !Task.isCancelled {
                guard let self else { return }
                let (frame, primaryHeight) = await MainActor.run {
                    let frame = self.rememberedButtonFrame ?? self.buttonPanel.frame
                    let primaryHeight = NSScreen.screens.first?.frame.height ?? 0
                    return (frame, primaryHeight)
                }

                if primaryHeight > 0 {
                    let isFullscreen = await Task.detached(priority: .utility) {
                        probe(frame, primaryHeight)
                    }.value
                    if Task.isCancelled { return }
                    await MainActor.run { [weak self] in
                        self?.setSuppressedForFullscreen(isFullscreen)
                    }
                }

                if intervalNs > 0 {
                    try? await Task.sleep(nanoseconds: intervalNs)
                } else {
                    break
                }
            }
        }
    }

    private func stopFullscreenPolling() {
        fullscreenPollTask?.cancel()
        fullscreenPollTask = nil
    }

    // MARK: - Button Context Menu (`PastePanelButtonWindow.kt`)

    private func presentButtonContextMenu(at localPoint: NSPoint, in view: NSView) {
        // The menu and the panel never show together (Kotlin `PastePanelButtonWindow.kt`).
        hidePanel()

        let menu = NSMenu()
        menu.userInterfaceLayoutDirection = localeStore.appKitLayoutDirection

        for entry in PastePanelButtonMenuEntry.orderedEntries {
            switch entry {
            case .separator:
                menu.addItem(.separator())
            case .showMain:
                let item = NSMenuItem(
                    title: localeStore.t("show_main"),
                    action: #selector(handleMenuShowMain),
                    keyEquivalent: ""
                )
                item.target = self
                menu.addItem(item)
            case .settings:
                let item = NSMenuItem(
                    title: localeStore.t("settings"),
                    action: #selector(handleMenuSettings),
                    keyEquivalent: ""
                )
                item.target = self
                menu.addItem(item)
            case .shortcutKeys:
                let item = NSMenuItem(
                    title: localeStore.t("shortcut_keys"),
                    action: #selector(handleMenuShortcutKeys),
                    keyEquivalent: ""
                )
                item.target = self
                menu.addItem(item)
            case .hidePastePanelButton:
                let item = NSMenuItem(
                    title: localeStore.t("hide_paste_panel_button"),
                    action: #selector(handleMenuHideButton),
                    keyEquivalent: ""
                )
                item.target = self
                menu.addItem(item)
            case .quit:
                let item = NSMenuItem(
                    title: localeStore.t("quit"),
                    action: #selector(handleMenuQuit),
                    keyEquivalent: ""
                )
                item.target = self
                menu.addItem(item)
            }
        }

        menu.popUp(positioning: nil, at: localPoint, in: view)
    }

    @objc private func handleMenuShowMain() {
        onShowMainWindow?()
    }

    @objc private func handleMenuSettings() {
        onOpenSettings?()
    }

    @objc private func handleMenuShortcutKeys() {
        onOpenShortcutKeys?()
    }

    @objc private func handleMenuHideButton() {
        onHideButtonRequested?()
    }

    public func validateMenuItem(_ menuItem: NSMenuItem) -> Bool {
        if menuItem.action == #selector(handleMenuQuit) {
            return isQuitEnabled?() ?? true
        }
        return true
    }

    @objc private func handleMenuQuit() {
        guard isQuitEnabled?() ?? true else { return }
        onQuitApplication?()
    }
}
