import AppKit
import CrossPasteFFI
import SwiftUI

/// Transparent borderless non-activating `NSPanel` hosting the `CrossPaste Editor` speech bubble.
///
/// Positioned one window level above the Search Window (matching Kotlin `MacAcrylicEffect(levelOffset = 1)`)
/// so clicking the Search Window while the bubble is open can never stack the Search Window over it.
public final class CrossPasteBubblePanel: NSPanel {
    public var onEscape: (() -> Void)?

    public init(contentRect: NSRect) {
        super.init(
            contentRect: contentRect,
            styleMask: [.borderless, .nonactivatingPanel],
            backing: .buffered,
            defer: false
        )
        title = "CrossPaste Editor"
        isFloatingPanel = true
        isOpaque = false
        backgroundColor = .clear
        hasShadow = true
        isMovable = false
        hidesOnDeactivate = false
        collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .transient]
    }

    public override var canBecomeKey: Bool { true }
    public override var canBecomeMain: Bool { false }

    public override func cancelOperation(_ sender: Any?) {
        onEscape?()
    }

    public override func keyDown(with event: NSEvent) {
        if event.keyCode == 53 {
            onEscape?()
            return
        }
        super.keyDown(with: event)
    }
}

/// Manages the window lifecycle, positioning, and modal attention flash of the macOS Bubble Editor
/// (`CrossPaste Editor`), 1:1 with Kotlin `BubbleWindow.kt`, delegating edit session state and
/// persistence to `BubbleEditorStore`.
@MainActor
public final class BubbleWindowController: NSObject, NSWindowDelegate {
    public let store: BubbleEditorStore

    /// Invoked when the user closes the bubble via Esc / Close / Save so the Search Window
    /// reclaims keyboard focus (matching Kotlin `SearchWindow.kt` lines 553-564).
    public var onClosed: ((Bool) -> Void)?

    /// Invoked when focus leaves the bubble to an external application (neither Search Window nor
    /// Main Window), so both the bubble and Search Window dismiss together (matching Kotlin
    /// `BubbleWindow.kt` lines 316-322).
    public var onFocusLostToExternalApp: (() -> Void)?

    /// Invoked after a save attempt to display `save_successful` / `save_failed` toast feedback.
    public var onEditOutcome: ((Bool) -> Void)? {
        get { store.onEditOutcome }
        set { store.onEditOutcome = newValue }
    }

    private let localeStore: LocaleStore
    private var _panel: CrossPasteBubblePanel?
    private var hostingView: NSHostingView<BubbleEditorRootView>?
    private weak var searchPanel: NSPanel?
    private var attentionTask: Task<Void, Never>?
    private var gracePeriodTask: Task<Void, Never>?
    private var ignoreFocusLoss = false
    private var isClosing = false
    private var lastPanelFrame: NSRect = NSRect(origin: .zero, size: BubbleWindowMetrics.windowSize)

    public var isVisible: Bool { _panel?.isVisible ?? false }
    public var panelFrame: NSRect { _panel?.frame ?? lastPanelFrame }
    public var window: NSPanel { ensurePanel() }
    public var hasResidentWindow: Bool { _panel != nil || hostingView != nil }

    public init(localeStore: LocaleStore, store: BubbleEditorStore? = nil) {
        self.localeStore = localeStore
        self.store = store ?? BubbleEditorStore()
        super.init()
    }

    deinit {
        attentionTask?.cancel()
        gracePeriodTask?.cancel()
    }

    public func updateAppearance(themeMode: ThemeMode, fontFamily: String?) {
        store.updateAppearance(themeMode: themeMode, fontFamily: fontFamily)
        guard let panel = _panel else { return }
        let isDark = FloatingPanelController.resolveIsDark(themeMode: themeMode)
        panel.appearance = NSAppearance(named: isDark ? .darkAqua : .aqua)
    }

    /// Opens the bubble editor for `pasteId` anchored above `searchPanel` at `itemCenterX`.
    public func show(
        pasteId: Int64,
        itemCenterX: CGFloat?,
        searchPanel: NSPanel,
        host: AppHostProtocol,
        themeMode: ThemeMode,
        fontFamily: String?
    ) {
        let panel = ensurePanel()
        self.searchPanel = searchPanel
        isClosing = false
        attentionTask?.cancel()

        updateAppearance(themeMode: themeMode, fontFamily: fontFamily)
        panel.level = NSWindow.Level(rawValue: searchPanel.level.rawValue + 1)

        updateAnchor(searchFrame: searchPanel.frame, itemCenterX: itemCenterX)
        store.open(pasteId: pasteId, host: host)

        ignoreFocusLoss = true
        gracePeriodTask?.cancel()
        gracePeriodTask = Task { @MainActor [weak self] in
            try? await Task.sleep(nanoseconds: 350_000_000)
            guard !Task.isCancelled else { return }
            self?.ignoreFocusLoss = false
        }

        panel.orderFrontRegardless()
        panel.makeKey()
        panel.invalidateShadow()
    }

    /// Updates bubble screen position and tail alignment when the search panel resizes or the
    /// edited card's horizontal coordinate changes.
    public func updateAnchor(searchFrame: NSRect, itemCenterX: CGFloat?) {
        let screen = NSScreen.screens.first(where: { $0.frame.intersects(searchFrame) })
            ?? NSScreen.main
            ?? NSScreen.screens.first
        let placement = BubbleWindowMetrics.placement(
            searchFrame: searchFrame,
            itemCenterX: itemCenterX,
            visibleScreenFrame: screen?.visibleFrame
        )
        store.tailCenterFraction = Double(placement.tailCenterFraction)
        lastPanelFrame = placement.frame
        if let panel = _panel, panel.frame != placement.frame {
            panel.setFrame(placement.frame, display: true)
            panel.invalidateShadow()
        }
    }

    /// Closes the bubble window. When `restoreSearchFocus` is true, notifies the caller to hand
    /// keyboard focus back to the Search Window.
    public func hide(restoreSearchFocus: Bool) {
        guard (_panel?.isVisible ?? false) || store.isOpen || store.isLoading || store.session != nil else { return }
        isClosing = true
        attentionTask?.cancel()
        gracePeriodTask?.cancel()
        ignoreFocusLoss = false
        if let panel = _panel {
            lastPanelFrame = panel.frame
        }
        store.close()
        _panel?.orderOut(nil)
        teardownIdleWindow()
        isClosing = false
        onClosed?(restoreSearchFocus)
    }

    /// Releases the hidden bubble panel and its SwiftUI hosting tree so closed editor instances
    /// retain zero AppKit / CoreAnimation backing memory.
    public func teardownIdleWindow() {
        guard let panel = _panel, !panel.isVisible else { return }
        lastPanelFrame = panel.frame
        hostingView?.removeFromSuperview()
        hostingView = nil
        panel.delegate = nil
        panel.onEscape = nil
        panel.contentView = nil
        panel.orderOut(nil)
        panel.close()
        _panel = nil
    }

    /// Modal attention cue when the user clicks the blocked Search Window while the bubble is open:
    /// beeps, raises the bubble with focus, and pulses its outline twice (1:1 with Kotlin).
    public func requestAttention() {
        guard let panel = _panel, panel.isVisible else { return }
        NSSound.beep()
        panel.orderFrontRegardless()
        panel.makeKey()

        attentionTask?.cancel()
        attentionTask = Task { @MainActor [weak self] in
            guard let self else { return }
            let durationSec = Double(BubbleWindowMetrics.attentionFlashMs) / 1000.0
            let sleepNs = BubbleWindowMetrics.attentionFlashMs * 1_000_000
            for _ in 0..<2 {
                guard !Task.isCancelled, self.isVisible else { break }
                withAnimation(.linear(duration: durationSec)) {
                    self.store.attentionFlashAlpha = 1.0
                }
                try? await Task.sleep(nanoseconds: sleepNs)
                guard !Task.isCancelled, self.isVisible else { break }
                withAnimation(.linear(duration: durationSec)) {
                    self.store.attentionFlashAlpha = 0.0
                }
                try? await Task.sleep(nanoseconds: sleepNs)
            }
            self.store.attentionFlashAlpha = 0.0
        }
    }

    // MARK: - NSWindowDelegate

    public func windowDidResignKey(_ notification: Notification) {
        guard let panel = _panel, panel.isVisible, !isClosing, !ignoreFocusLoss else { return }

        // Defer one run-loop tick so AppKit finishes transferring `keyWindow` to the destination.
        DispatchQueue.main.async { [weak self] in
            guard let self, let panel = self._panel, panel.isVisible, !self.isClosing, !self.ignoreFocusLoss else { return }
            if panel.isKeyWindow {
                return
            }
            if let keyWin = NSApp.keyWindow,
               keyWin === self.searchPanel || keyWin.title == "CrossPaste"
            {
                return
            }
            self.onFocusLostToExternalApp?()
        }
    }

    // MARK: - Content View

    private func ensurePanel() -> CrossPasteBubblePanel {
        if let existing = _panel {
            if hostingView == nil {
                installContentView(into: existing)
            }
            return existing
        }
        let panel = CrossPasteBubblePanel(contentRect: lastPanelFrame)
        panel.delegate = self
        panel.onEscape = { [weak self] in
            self?.hide(restoreSearchFocus: true)
        }
        let isDark = FloatingPanelController.resolveIsDark(themeMode: store.themeMode)
        panel.appearance = NSAppearance(named: isDark ? .darkAqua : .aqua)
        installContentView(into: panel)
        _panel = panel
        return panel
    }

    private func installContentView(into panel: CrossPasteBubblePanel) {
        let rootView = BubbleEditorRootView(
            store: store,
            localeStore: localeStore,
            onClose: { [weak self] in
                self?.hide(restoreSearchFocus: true)
            }
        )
        let hosting = NSHostingView(rootView: rootView)
        hosting.sizingOptions = []
        hosting.frame = NSRect(origin: .zero, size: panel.frame.size)
        hosting.autoresizingMask = [.width, .height]
        panel.contentView = hosting
        hostingView = hosting
    }
}
