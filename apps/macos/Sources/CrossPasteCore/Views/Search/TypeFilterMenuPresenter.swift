import AppKit
import CrossPasteFFI
import SwiftUI

/// Non-activating borderless floating panel that hosts the opaque type-filter dropdown menu
/// without stealing key-window focus from the bottom search panel.
private final class TypeFilterMenuPanel: NSPanel {
    init(contentRect: NSRect) {
        super.init(
            contentRect: contentRect,
            styleMask: [.nonactivatingPanel, .borderless],
            backing: .buffered,
            defer: false
        )
        isFloatingPanel = true
        isOpaque = false
        backgroundColor = .clear
        hasShadow = true
        hidesOnDeactivate = false
        isReleasedWhenClosed = false
        collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .transient]
    }

    override var canBecomeKey: Bool { false }
    override var canBecomeMain: Bool { false }
}

/// Opaque SwiftUI dropdown menu for selecting a clipboard type filter, matching Kotlin
/// `SearchTrailingIcon.kt` (no checkmark column, solid high-contrast background, container fill
/// for active selection, and accent highlight for keyboard/pointer focus).
public struct TypeFilterMenuContentView: View {
    @ObservedObject public var store: HistoryStore
    @ObservedObject private var localeStore: LocaleStore
    public let onSelect: (PasteKind?) -> Void

    @ObservedObject private var systemAppearance: SystemAppearanceObserver

    private var activeTheme: CrossPasteTheme {
        let isDark = CrossPasteFFI.resolveIsDark(
            themeMode: store.themeMode,
            isSystemDark: systemAppearance.isSystemDark
        )
        return CrossPasteTheme.resolve(isDark: isDark, fontFamily: store.uiFontFamily)
    }

    @MainActor
    public init(
        store: HistoryStore,
        systemAppearance: SystemAppearanceObserver? = nil,
        onSelect: @escaping (PasteKind?) -> Void
    ) {
        self.store = store
        self._localeStore = ObservedObject(wrappedValue: store.localeStore)
        self._systemAppearance = ObservedObject(wrappedValue: systemAppearance ?? .shared)
        self.onSelect = onSelect
    }

    public var body: some View {
        let theme = activeTheme
        let shape = RoundedRectangle(cornerRadius: TypeFilterMenuPresenter.cornerRadius, style: .continuous)

        VStack(alignment: .leading, spacing: TypeFilterMenuPresenter.rowSpacing) {
            ForEach(Array(SearchWindowMetrics.filterTypeChoices.enumerated()), id: \.offset) { index, choice in
                menuRow(index: index, choice: choice, theme: theme)
            }
        }
        .padding(.horizontal, TypeFilterMenuPresenter.horizontalPadding)
        .padding(.vertical, TypeFilterMenuPresenter.verticalPadding)
        .frame(
            width: TypeFilterMenuPresenter.menuWidth,
            height: TypeFilterMenuPresenter.menuSize(itemCount: SearchWindowMetrics.filterTypeChoices.count).height
        )
        .background(theme.surfaceBright)
        .clipShape(shape)
        .overlay(
            shape
                .strokeBorder(theme.outlineVariant, lineWidth: 1)
                .allowsHitTesting(false)
        )
        .environment(\.crossPasteTheme, theme)
        .environment(\.crossPasteFontFamily, store.uiFontFamily)
        .environment(\.layoutDirection, localeStore.swiftUILayoutDirection)
        .environment(\.colorScheme, theme.colorScheme)
        .preferredColorScheme(theme.colorScheme)
    }

    private func iconTint(for choice: PasteKind?, theme: CrossPasteTheme) -> Color {
        guard let choice else { return theme.onSurfaceVariant }
        let colors = SearchWindowMetrics.defaultTypeIconColors(for: choice, isDark: theme.isDark)
        return ColorFormatting.swiftUIColor(fromArgb: colors.foregroundArgb)
    }

    private func menuRow(index: Int, choice: PasteKind?, theme: CrossPasteTheme) -> some View {
        let title = choice.map { localeStore.pasteKindTitle(for: $0) } ?? localeStore.t("all")
        let isSelected = store.selectedKind == choice
        let isHighlighted = store.highlightedTypeIndex == index

        let rowBackground: Color = isSelected ? theme.secondaryContainer : theme.surfaceBright
        let textColor: Color = isSelected ? theme.onSecondaryContainer : theme.onSurface

        return HStack(spacing: 10) {
            CrossPasteIconView(SearchWindowMetrics.icon(for: choice), size: 18)
                .foregroundStyle(iconTint(for: choice, theme: theme))

            Text(title)
                .font(theme.font(size: 13, weight: isSelected ? .semibold : .medium))
                .foregroundStyle(textColor)
                .lineLimit(1)

            Spacer(minLength: 0)
        }
        .padding(.horizontal, 10)
        .frame(height: TypeFilterMenuPresenter.rowHeight)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(
            RoundedRectangle(cornerRadius: 6, style: .continuous)
                .fill(rowBackground)
        )
        .keyboardHighlightRing(visible: isHighlighted, outset: 0, cornerRadius: 6)
        .contentShape(RoundedRectangle(cornerRadius: 6, style: .continuous))
        .onHover { hovering in
            if hovering && store.highlightedTypeIndex != index {
                store.highlightedTypeIndex = index
            }
        }
        .onTapGesture {
            onSelect(choice)
        }
        .accessibilityElement(children: .ignore)
        .accessibilityIdentifier("TypeFilterOption-\(title)")
        .accessibilityLabel(title)
        .accessibilityAddTraits(isSelected ? [.isButton, .isSelected] : [.isButton])
    }
}

/// Presents the type-filter dropdown as an opaque, non-activating floating child panel aligned to
/// the search field's right edge. Avoids macOS Liquid Glass `NSMenu` bleed-through and forced
/// checkmark gutters while keeping keyboard navigation (`↑`/`↓`/`↵`/`Esc`) inside the search panel.
@MainActor
public final class TypeFilterMenuPresenter {
    public nonisolated static let menuWidth: CGFloat = 136
    public nonisolated static let rowHeight: CGFloat = 28
    public nonisolated static let rowSpacing: CGFloat = 2
    public nonisolated static let horizontalPadding: CGFloat = 5
    public nonisolated static let verticalPadding: CGFloat = 5
    public nonisolated static let cornerRadius: CGFloat = 10

    private var menuPanel: TypeFilterMenuPanel?
    private weak var parentWindow: NSWindow?
    private var localMouseMonitor: Any?
    private var onDismissCallback: (() -> Void)?
    private var triggerExclusionRectInParent: CGRect = .zero

    public var isPresented: Bool {
        menuPanel?.isVisible ?? false
    }

    public var presentedFrame: NSRect? {
        menuPanel?.frame
    }

    public var presentedPanelAppearanceName: NSAppearance.Name? {
        menuPanel?.appearance?.name
    }

    public init() {}

    /// Synchronizes the open dropdown panel's appearance with the parent search window whenever
    /// the user changes theme mode or macOS switches light/dark appearance while the menu is open.
    public func updateAppearance(isDark: Bool) {
        guard let panel = menuPanel else { return }
        let targetName: NSAppearance.Name = isDark ? .darkAqua : .aqua
        if panel.appearance?.name != targetName {
            panel.appearance = NSAppearance(named: targetName)
        }
    }

    public nonisolated static func menuSize(
        itemCount: Int = SearchWindowMetrics.filterTypeChoices.count
    ) -> NSSize {
        let count = max(1, itemCount)
        let height = verticalPadding * 2
            + CGFloat(count) * rowHeight
            + CGFloat(max(0, count - 1)) * rowSpacing
        return NSSize(width: menuWidth, height: height)
    }

    /// Computes the floating menu panel's screen-coordinate frame (AppKit bottom-left origin) so its
    /// right edge aligns with `searchFieldFrame.maxX` and its top edge sits `verticalGap` below
    /// `searchFieldFrame.maxY`, clamped to stay inside `screenFrame`.
    public static func panelFrame(
        searchFieldFrame: CGRect,
        parentPanelFrame: NSRect,
        screenFrame: NSRect?,
        menuSize: NSSize = TypeFilterMenuPresenter.menuSize(),
        verticalGap: CGFloat = 4
    ) -> NSRect {
        let effectiveFrame: CGRect
        if searchFieldFrame.width > 0 && searchFieldFrame.height > 0 {
            effectiveFrame = searchFieldFrame
        } else {
            let fallbackWidth = min(600, max(360, parentPanelFrame.width - 64))
            effectiveFrame = CGRect(
                x: (parentPanelFrame.width - fallbackWidth) / 2,
                y: 12,
                width: fallbackWidth,
                height: 40
            )
        }

        let bounds = screenFrame ?? parentPanelFrame
        let rawX = parentPanelFrame.minX + effectiveFrame.maxX - menuSize.width
        let minX = bounds.minX + 8
        let maxX = max(minX, bounds.maxX - menuSize.width - 8)
        let x = min(max(rawX, minX), maxX)

        // SwiftUI `searchFieldFrame` uses top-left origin inside the parent panel.
        let belowTopY = parentPanelFrame.maxY - (effectiveFrame.maxY + verticalGap)
        let belowY = belowTopY - menuSize.height
        let minY = bounds.minY + 8
        let maxY = max(minY, bounds.maxY - menuSize.height - 8)

        let y: CGFloat
        if belowY >= minY {
            y = min(belowY, maxY)
        } else {
            // Flip above the search field when bottom space is insufficient (e.g. 250pt min height)
            // so the menu never overlaps the search field or its type-filter trigger button.
            let aboveY = parentPanelFrame.maxY - effectiveFrame.minY + verticalGap
            y = min(max(aboveY, minY), maxY)
        }

        return NSRect(x: x, y: y, width: menuSize.width, height: menuSize.height)
    }

    public func present(
        store: HistoryStore,
        searchFieldFrame: CGRect,
        in parentWindow: NSWindow,
        isDark: Bool? = nil,
        onSelect: @escaping (PasteKind?) -> Void,
        onDismiss: @escaping () -> Void
    ) {
        dismiss(notify: false)

        let size = Self.menuSize(itemCount: SearchWindowMetrics.filterTypeChoices.count)
        let screenFrame = parentWindow.screen?.frame ?? NSScreen.main?.frame
        let targetFrame = Self.panelFrame(
            searchFieldFrame: searchFieldFrame,
            parentPanelFrame: parentWindow.frame,
            screenFrame: screenFrame,
            menuSize: size
        )

        let resolvedIsDark = isDark ?? FloatingPanelController.resolveIsDark(
            themeMode: store.themeMode,
            systemAppearance: parentWindow.effectiveAppearance
        )

        let panel = TypeFilterMenuPanel(contentRect: targetFrame)
        panel.level = NSWindow.Level(rawValue: parentWindow.level.rawValue + 1)
        panel.appearance = NSAppearance(named: resolvedIsDark ? .darkAqua : .aqua)

        let rootView = TypeFilterMenuContentView(store: store) { [weak self] kind in
            self?.dismiss(notify: false)
            onSelect(kind)
            onDismiss()
        }

        let hosting = NSHostingView(rootView: rootView)
        hosting.frame = NSRect(origin: .zero, size: targetFrame.size)
        hosting.autoresizingMask = [.width, .height]
        panel.contentView = hosting
        panel.setFrame(targetFrame, display: true)

        parentWindow.addChildWindow(panel, ordered: .above)
        panel.orderFrontRegardless()

        self.menuPanel = panel
        self.parentWindow = parentWindow
        self.onDismissCallback = onDismiss

        // Exclude the trailing trigger button region so clicking the trigger button toggles the
        // menu closed via its own action instead of dismissing and immediately reopening.
        if searchFieldFrame.width > 0 && searchFieldFrame.height > 0 {
            self.triggerExclusionRectInParent = CGRect(
                x: searchFieldFrame.maxX - 42,
                y: searchFieldFrame.minY,
                width: 42,
                height: searchFieldFrame.height
            )
        } else {
            self.triggerExclusionRectInParent = .zero
        }

        installLocalMouseMonitor()
    }

    public func dismiss(notify: Bool = true) {
        removeLocalMouseMonitor()
        if let panel = menuPanel {
            parentWindow?.removeChildWindow(panel)
            panel.orderOut(nil)
            menuPanel = nil
        }
        parentWindow = nil
        let callback = onDismissCallback
        onDismissCallback = nil
        if notify {
            callback?()
        }
    }

    private func installLocalMouseMonitor() {
        removeLocalMouseMonitor()
        localMouseMonitor = NSEvent.addLocalMonitorForEvents(matching: [.leftMouseDown, .rightMouseDown]) { [weak self] event in
            guard let self, let panel = self.menuPanel, panel.isVisible else { return event }
            if event.window === panel {
                return event
            }
            if let parent = self.parentWindow, event.window === parent,
               self.triggerExclusionRectInParent != .zero
            {
                let loc = event.locationInWindow
                let topOriginY = parent.frame.height - loc.y
                if self.triggerExclusionRectInParent.contains(CGPoint(x: loc.x, y: topOriginY)) {
                    return event
                }
            }
            self.dismiss(notify: true)
            return event
        }
    }

    private func removeLocalMouseMonitor() {
        if let monitor = localMouseMonitor {
            NSEvent.removeMonitor(monitor)
            localMouseMonitor = nil
        }
    }
}
