import AppKit
import CrossPasteFFI
import SwiftUI

// MARK: - Shared Setting Building Blocks (Kotlin `Settings.kt`, `Settings.desktop.kt`, `SectionHeader.kt` parity)

struct SettingSectionHeader: View {
    let title: String
    var topPadding: CGFloat = 0
    var infoTooltip: String? = nil

    @Environment(\.crossPasteTheme) private var theme

    var body: some View {
        HStack(alignment: .center, spacing: CrossPasteUISize.tiny3X) {
            Text(title)
                .font(theme.font(size: 14, weight: .semibold))
                .foregroundStyle(theme.sectionTitleColor)
            if let infoTooltip, !infoTooltip.isEmpty {
                SectionInfoBadge(tooltip: infoTooltip)
                    // Compensate for macOS 14pt SF Pro / PingFang line-box headroom so the
                    // circular info icon sits optically centered against both CJK and Latin titles.
                    .alignmentGuide(VerticalAlignment.center) { $0[VerticalAlignment.center] - 1 }
            }
            Spacer()
        }
        .padding(.top, topPadding)
        .padding(.horizontal, CrossPasteUISize.tiny)
        .padding(.bottom, CrossPasteUISize.tiny3X)
    }
}

private struct SectionInfoBadge: View {
    let tooltip: String

    @Environment(\.crossPasteTheme) private var theme
    @Environment(\.layoutDirection) private var layoutDirection
    @State private var isHovered = false

    var body: some View {
        CrossPasteIconView(.info, size: 14)
            .foregroundStyle(
                isHovered
                    ? theme.sectionTitleColor
                    : theme.sectionTitleColor.opacity(0.75)
            )
            .frame(width: 20, height: 20)
            .background(
                Circle()
                    .fill(isHovered ? theme.onSurface.opacity(0.06) : Color.clear)
            )
            .contentShape(Circle())
            .onHover { isHovered = $0 }
            .background(
                HoverTooltipAnchor(
                    text: tooltip,
                    isVisible: isHovered,
                    theme: theme,
                    isRightToLeft: layoutDirection == .rightToLeft
                )
            )
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(tooltip)
    }
}

/// Deterministic text measurement and placement helper for floating `NSPanel` hover tooltips.
@MainActor
public enum HoverTooltipLayout {
    public static let maxTextWidth: CGFloat = 248
    public static let horizontalPadding: CGFloat = 11
    public static let verticalPadding: CGFloat = 8
    public static let anchorGap: CGFloat = 6
    public static let screenEdgeMargin: CGFloat = 8

    public struct Measurement: Equatable {
        public let textSize: NSSize
        public let panelSize: NSSize
    }

    public static func makeLabel(
        text: String,
        theme: CrossPasteTheme,
        isRightToLeft: Bool
    ) -> (label: NSTextField, measurement: Measurement) {
        let font = CrossPasteFontResolver.nsFont(
            familyName: theme.fontFamily,
            size: 12,
            weight: .regular
        )
        let paragraphStyle = NSMutableParagraphStyle()
        paragraphStyle.lineSpacing = 3
        paragraphStyle.lineBreakMode = .byWordWrapping
        paragraphStyle.alignment = isRightToLeft ? .right : .left
        paragraphStyle.baseWritingDirection = isRightToLeft ? .rightToLeft : .leftToRight

        let attributed = NSAttributedString(
            string: text,
            attributes: [
                .font: font,
                .foregroundColor: NSColor(argb: theme.palette.scheme.onSurface),
                .paragraphStyle: paragraphStyle,
            ]
        )

        let label = NSTextField(wrappingLabelWithString: text)
        label.attributedStringValue = attributed
        label.usesSingleLineMode = false
        label.cell?.wraps = true
        label.cell?.isScrollable = false
        label.maximumNumberOfLines = 0
        label.lineBreakMode = .byWordWrapping
        label.preferredMaxLayoutWidth = maxTextWidth
        label.drawsBackground = false
        label.isBezeled = false
        label.isEditable = false
        label.isSelectable = false

        let initialFit = label.sizeThatFits(
            NSSize(width: maxTextWidth, height: .greatestFiniteMagnitude)
        )
        let textWidth = ceil(min(maxTextWidth, initialFit.width)) + 2
        label.preferredMaxLayoutWidth = textWidth
        let finalFit = label.sizeThatFits(
            NSSize(width: textWidth, height: .greatestFiniteMagnitude)
        )
        let textHeight = max(1, ceil(finalFit.height))

        let textSize = NSSize(width: textWidth, height: textHeight)
        let panelSize = NSSize(
            width: textWidth + horizontalPadding * 2,
            height: textHeight + verticalPadding * 2
        )
        return (label, Measurement(textSize: textSize, panelSize: panelSize))
    }

    public static func panelFrame(
        for panelSize: NSSize,
        anchorOnScreen: NSRect,
        visibleFrame: NSRect
    ) -> NSRect {
        var originX = anchorOnScreen.midX - panelSize.width / 2
        let minX = visibleFrame.minX + screenEdgeMargin
        let maxX = visibleFrame.maxX - panelSize.width - screenEdgeMargin
        if maxX >= minX {
            originX = min(max(originX, minX), maxX)
        }

        var originY = anchorOnScreen.minY - anchorGap - panelSize.height
        if originY < visibleFrame.minY + screenEdgeMargin {
            originY = anchorOnScreen.maxY + anchorGap
        }

        return NSRect(
            origin: NSPoint(x: round(originX), y: round(originY)),
            size: panelSize
        )
    }
}

/// Anchors a non-activating, click-through `NSPanel` hover tooltip to a SwiftUI view so
/// multi-line explanations size tightly to their content and never clip inside scroll views.
private struct HoverTooltipAnchor: NSViewRepresentable {
    let text: String
    let isVisible: Bool
    let theme: CrossPasteTheme
    let isRightToLeft: Bool

    func makeCoordinator() -> Coordinator {
        Coordinator()
    }

    func makeNSView(context: Context) -> AnchorView {
        let view = AnchorView(frame: .zero)
        let coordinator = context.coordinator
        view.onDetach = { [weak coordinator] in
            coordinator?.hideImmediately()
        }
        return view
    }

    func updateNSView(_ nsView: AnchorView, context: Context) {
        context.coordinator.update(
            anchorView: nsView,
            text: text,
            isVisible: isVisible,
            theme: theme,
            isRightToLeft: isRightToLeft
        )
    }

    static func dismantleNSView(_ nsView: AnchorView, coordinator: Coordinator) {
        nsView.onDetach = nil
        coordinator.hideImmediately()
    }

    final class AnchorView: NSView {
        var onDetach: (() -> Void)?

        override func viewWillMove(toWindow newWindow: NSWindow?) {
            super.viewWillMove(toWindow: newWindow)
            if newWindow == nil {
                onDetach?()
            }
        }
    }

    @MainActor
    final class Coordinator {
        private static let hoverShowDelaySeconds: TimeInterval = 0.12

        private var panel: NSPanel?
        private weak var attachedParentWindow: NSWindow?
        private var showWorkItem: DispatchWorkItem?
        private var dismissObservers: [NSObjectProtocol] = []
        private var isCurrentlyVisible = false
        private var renderedSignature: RenderSignature?

        private struct RenderSignature: Equatable {
            let text: String
            let isDark: Bool
            let fontFamily: String?
            let isRightToLeft: Bool
        }

        func update(
            anchorView: NSView,
            text: String,
            isVisible: Bool,
            theme: CrossPasteTheme,
            isRightToLeft: Bool
        ) {
            let signature = RenderSignature(
                text: text,
                isDark: theme.isDark,
                fontFamily: theme.fontFamily,
                isRightToLeft: isRightToLeft
            )

            guard isVisible, !text.isEmpty else {
                hideImmediately()
                return
            }

            if isCurrentlyVisible {
                if renderedSignature != signature {
                    showTooltip(
                        from: anchorView,
                        text: text,
                        theme: theme,
                        isRightToLeft: isRightToLeft,
                        signature: signature
                    )
                }
                return
            }

            showWorkItem?.cancel()
            let work = DispatchWorkItem { [weak self, weak anchorView] in
                guard let self, let anchorView else { return }
                self.showTooltip(
                    from: anchorView,
                    text: text,
                    theme: theme,
                    isRightToLeft: isRightToLeft,
                    signature: signature
                )
            }
            showWorkItem = work
            DispatchQueue.main.asyncAfter(
                deadline: .now() + Self.hoverShowDelaySeconds,
                execute: work
            )
        }

        func hideImmediately() {
            showWorkItem?.cancel()
            showWorkItem = nil
            removeDismissObservers()

            if let panel {
                attachedParentWindow?.removeChildWindow(panel)
                panel.orderOut(nil)
            }
            attachedParentWindow = nil
            isCurrentlyVisible = false
            renderedSignature = nil
        }

        private func showTooltip(
            from anchorView: NSView,
            text: String,
            theme: CrossPasteTheme,
            isRightToLeft: Bool,
            signature: RenderSignature
        ) {
            guard let parentWindow = anchorView.window, parentWindow.isVisible else {
                hideImmediately()
                return
            }

            let (label, measurement) = HoverTooltipLayout.makeLabel(
                text: text,
                theme: theme,
                isRightToLeft: isRightToLeft
            )
            let panelSize = measurement.panelSize

            let container = NSView(frame: NSRect(origin: .zero, size: panelSize))
            container.wantsLayer = true
            let bgArgb = theme.isDark
                ? theme.palette.scheme.surfaceContainerHigh
                : theme.palette.ui.sectionCardBackground
            container.layer?.backgroundColor = NSColor(argb: bgArgb).cgColor
            container.layer?.borderColor = NSColor(argb: theme.palette.ui.sectionCardBorder).cgColor
            container.layer?.borderWidth = 1
            container.layer?.cornerRadius = CrossPasteUISize.tiny
            container.layer?.cornerCurve = .continuous
            container.layer?.masksToBounds = true

            label.frame = NSRect(
                x: HoverTooltipLayout.horizontalPadding,
                y: HoverTooltipLayout.verticalPadding,
                width: measurement.textSize.width,
                height: measurement.textSize.height
            )
            container.addSubview(label)

            let tooltipPanel = panel ?? makePanel()
            panel = tooltipPanel

            if let previousParent = attachedParentWindow, previousParent !== parentWindow {
                previousParent.removeChildWindow(tooltipPanel)
                attachedParentWindow = nil
            }

            tooltipPanel.appearance = NSAppearance(named: theme.isDark ? .darkAqua : .aqua)
            tooltipPanel.contentView = container
            tooltipPanel.level = parentWindow.level

            let anchorInWindow = anchorView.convert(anchorView.bounds, to: nil)
            let anchorOnScreen = parentWindow.convertToScreen(anchorInWindow)
            let visibleFrame = (parentWindow.screen ?? NSScreen.main)?.visibleFrame
                ?? NSRect(x: -10_000, y: -10_000, width: 20_000, height: 20_000)

            tooltipPanel.setFrame(
                HoverTooltipLayout.panelFrame(
                    for: panelSize,
                    anchorOnScreen: anchorOnScreen,
                    visibleFrame: visibleFrame
                ),
                display: true
            )

            if attachedParentWindow !== parentWindow {
                parentWindow.addChildWindow(tooltipPanel, ordered: .above)
                attachedParentWindow = parentWindow
            }
            tooltipPanel.orderFront(nil)
            tooltipPanel.invalidateShadow()

            installDismissObservers(parentWindow: parentWindow, anchorView: anchorView)
            isCurrentlyVisible = true
            renderedSignature = signature
        }

        private func makePanel() -> NSPanel {
            let panel = NSPanel(
                contentRect: .zero,
                styleMask: [.borderless, .nonactivatingPanel],
                backing: .buffered,
                defer: false
            )
            panel.isOpaque = false
            panel.backgroundColor = .clear
            panel.hasShadow = true
            panel.ignoresMouseEvents = true
            panel.hidesOnDeactivate = true
            panel.isReleasedWhenClosed = false
            panel.collectionBehavior = [.transient, .ignoresCycle]
            return panel
        }

        private func installDismissObservers(parentWindow: NSWindow, anchorView: NSView) {
            removeDismissObservers()
            let nc = NotificationCenter.default
            let dismiss: @Sendable (Notification) -> Void = { [weak self] _ in
                Task { @MainActor [weak self] in
                    self?.hideImmediately()
                }
            }
            dismissObservers.append(
                nc.addObserver(
                    forName: NSWindow.didResignKeyNotification,
                    object: parentWindow,
                    queue: .main,
                    using: dismiss
                )
            )
            dismissObservers.append(
                nc.addObserver(
                    forName: NSWindow.willCloseNotification,
                    object: parentWindow,
                    queue: .main,
                    using: dismiss
                )
            )
            if let clipView = anchorView.enclosingScrollView?.contentView {
                clipView.postsBoundsChangedNotifications = true
                dismissObservers.append(
                    nc.addObserver(
                        forName: NSView.boundsDidChangeNotification,
                        object: clipView,
                        queue: .main,
                        using: dismiss
                    )
                )
            }
        }

        private func removeDismissObservers() {
            let nc = NotificationCenter.default
            for token in dismissObservers {
                nc.removeObserver(token)
            }
            dismissObservers.removeAll()
        }
    }
}

struct SettingSectionCard<Content: View>: View {
    @ViewBuilder let content: Content

    @Environment(\.crossPasteTheme) private var theme

    var body: some View {
        let shape = RoundedRectangle(
            cornerRadius: CrossPasteUISize.sectionCardCornerRadius,
            style: .continuous
        )
        VStack(spacing: 0) {
            content
        }
        .background(theme.sectionCardBackground)
        .clipShape(shape)
        .overlay(
            shape.stroke(theme.sectionCardBorder, lineWidth: CrossPasteUISize.tiny5X)
        )
    }
}

struct SettingRowDivider: View {
    var leadingInset: CGFloat = CrossPasteUISize.settingDividerLeadingInset

    @Environment(\.crossPasteTheme) private var theme

    var body: some View {
        Rectangle()
            .fill(theme.outlineVariant)
            .frame(height: CrossPasteUISize.tiny5X)
            .padding(.leading, leadingInset)
    }
}

struct SettingIconBadge: View {
    let icon: CrossPasteIcon
    let iconColor: IconColorPair
    var isSmall: Bool = false

    var body: some View {
        let badgeSize = CrossPasteUISize.iconBadgeSize(isSmall: isSmall)
        let glyphSize = CrossPasteUISize.iconGlyphSize(isSmall: isSmall)
        let cornerRadius = CrossPasteUISize.iconBadgeCornerRadius(isSmall: isSmall)

        ZStack {
            RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
                .fill(Color(argb: iconColor.bgColor))
                .frame(width: badgeSize, height: badgeSize)
            CrossPasteIconView(icon, size: glyphSize)
                .foregroundStyle(Color(argb: iconColor.color))
        }
    }
}

struct SettingNavRow: View {
    let title: String
    var subtitle: String? = nil
    var icon: CrossPasteIcon? = nil
    var iconColor: IconColorPair? = nil
    var isSmall: Bool = false
    let action: () -> Void

    @Environment(\.crossPasteTheme) private var theme
    @State private var isHovered = false

    var body: some View {
        Button(action: action) {
            HStack(spacing: CrossPasteUISize.medium) {
                if let icon, let iconColor {
                    SettingIconBadge(icon: icon, iconColor: iconColor, isSmall: isSmall)
                }
                VStack(alignment: .leading, spacing: 3) {
                    Text(title)
                        .font(theme.font(size: 14, weight: .regular))
                        .foregroundStyle(theme.onSurface)
                        .lineLimit(1)
                    if let subtitle, !subtitle.isEmpty {
                        Text(subtitle)
                            .font(theme.font(size: 12, weight: .regular))
                            .foregroundStyle(theme.onSurfaceVariant)
                            .lineLimit(2)
                    }
                }
                Spacer(minLength: CrossPasteUISize.tiny)
                CrossPasteIconView(.chevronRight, size: 20)
                    .foregroundStyle(theme.onSurfaceVariant)
            }
            .padding(.horizontal, CrossPasteUISize.medium)
            .padding(.vertical, isSmall ? 8 : 12)
            .frame(
                minHeight: isSmall
                    ? CrossPasteUISize.smallSettingRowMinHeight
                    : CrossPasteUISize.settingRowMinHeight
            )
            .background(isHovered ? theme.onSurface.opacity(0.04) : Color.clear)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .onHover { isHovered = $0 }
    }
}

struct SettingSwitchRow: View {
    let title: String
    var subtitle: String? = nil
    var subtitleLineLimit: Int? = nil
    var icon: CrossPasteIcon? = nil
    var iconColor: IconColorPair? = nil
    var isSmall: Bool = false
    let isOn: Bool
    let onChange: (Bool) -> Void

    @Environment(\.crossPasteTheme) private var theme
    @State private var isHovered = false

    var body: some View {
        HStack(spacing: CrossPasteUISize.medium) {
            if let icon, let iconColor {
                SettingIconBadge(icon: icon, iconColor: iconColor, isSmall: isSmall)
            }
            VStack(alignment: .leading, spacing: 3) {
                Text(title)
                    .font(theme.font(size: 14, weight: .regular))
                    .foregroundStyle(theme.onSurface)
                    .lineLimit(1)
                if let subtitle, !subtitle.isEmpty {
                    if let subtitleLineLimit {
                        Text(subtitle)
                            .font(theme.font(size: 12, weight: .regular))
                            .foregroundStyle(theme.onSurfaceVariant)
                            .lineLimit(subtitleLineLimit)
                            .truncationMode(.tail)
                            .help(subtitle)
                    } else {
                        Text(subtitle)
                            .font(theme.font(size: 12, weight: .regular))
                            .foregroundStyle(theme.onSurfaceVariant)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                }
            }
            Spacer(minLength: CrossPasteUISize.tiny)
            Toggle(
                "",
                isOn: Binding(
                    get: { isOn },
                    set: { onChange($0) }
                )
            )
            .labelsHidden()
            .toggleStyle(.switch)
            .controlSize(isSmall ? .small : .regular)
        }
        .padding(.horizontal, CrossPasteUISize.medium)
        .padding(.vertical, isSmall ? 8 : 12)
        .frame(
            minHeight: isSmall
                ? CrossPasteUISize.smallSettingRowMinHeight
                : CrossPasteUISize.settingRowMinHeight
        )
        .background(isHovered ? theme.onSurface.opacity(0.04) : Color.clear)
        .contentShape(Rectangle())
        .onTapGesture {
            onChange(!isOn)
        }
        .onHover { isHovered = $0 }
    }
}

/// Pure stepping and numeric-draft validation helpers matching Kotlin `Counter.kt` (`Long` + `rule`).
public enum CounterControlLogic {
    public struct DraftChangeResult: Equatable, Sendable {
        public let displayText: String
        public let lastValidText: String
        public let committedValue: Int64?

        public init(displayText: String, lastValidText: String, committedValue: Int64?) {
            self.displayText = displayText
            self.lastValidText = lastValidText
            self.committedValue = committedValue
        }
    }

    public static func steppedValue(
        current: Int64,
        delta: Int64,
        minimum: Int64,
        maximum: Int64? = nil
    ) -> Int64? {
        let (next, overflow) = current.addingReportingOverflow(delta)
        guard !overflow, next >= minimum else { return nil }
        if let maximum, next > maximum {
            return nil
        }
        return next
    }

    public static func canStep(
        current: Int64,
        delta: Int64,
        minimum: Int64,
        maximum: Int64? = nil
    ) -> Bool {
        steppedValue(current: current, delta: delta, minimum: minimum, maximum: maximum) != nil
    }

    /// Resolves the base value used by `-` / `+` buttons: in `commitOnSubmitOnly` mode, a valid
    /// in-range `draftText` takes precedence over `currentValue` so stepping adjusts the user's
    /// active draft instead of overwriting it.
    public static func effectiveStepBase(
        draftText: String,
        currentValue: Int64,
        minimum: Int64,
        maximum: Int64? = nil,
        commitOnSubmitOnly: Bool
    ) -> Int64 {
        guard commitOnSubmitOnly,
              let draftValue = parseLiveInput(draftText, minimum: minimum, maximum: maximum)
        else {
            return currentValue
        }
        return draftValue
    }

    /// Parses whole digit-only text input matching Kotlin `Counter.kt` (`s.isNotEmpty() && s.all { it.isDigit() }`).
    public static func parseLiveInput(
        _ raw: String,
        minimum: Int64,
        maximum: Int64? = nil
    ) -> Int64? {
        guard !raw.isEmpty, raw.allSatisfy({ $0.isASCII && $0.isNumber }) else {
            return nil
        }
        guard let parsed = Int64(raw), parsed >= minimum else {
            return nil
        }
        if let maximum, parsed > maximum {
            return nil
        }
        return parsed
    }

    /// Validates an entire draft edit without stripping invalid characters into a different number.
    ///
    /// - Empty string is kept transiently so the user can clear the field before typing a new number.
    /// - Pure ASCII-digit prefixes below `minimum` (e.g. typing `"5"` on the way to `"512"` when
    ///   `minimum == 256`, or `"13"` on the way to `"13135"` for a port) are kept transiently without
    ///   committing; blur/Enter reverts them if left below `minimum`.
    /// - Any non-digit, negative, decimal, overflow, or `> maximum` string (e.g. `"-1"`, `"1.5"`) is
    ///   rejected and reverts to `lastValidText` without emitting a `committedValue`.
    public static func handleDraftChange(
        newText: String,
        lastValidText: String,
        currentValue: Int64,
        minimum: Int64,
        maximum: Int64? = nil,
        commitOnSubmitOnly: Bool = false
    ) -> DraftChangeResult {
        if newText.isEmpty {
            return DraftChangeResult(
                displayText: "",
                lastValidText: lastValidText,
                committedValue: nil
            )
        }
        guard newText.allSatisfy({ $0.isASCII && $0.isNumber }),
              let parsed = Int64(newText)
        else {
            return DraftChangeResult(
                displayText: lastValidText,
                lastValidText: lastValidText,
                committedValue: nil
            )
        }
        if let maximum, parsed > maximum {
            return DraftChangeResult(
                displayText: lastValidText,
                lastValidText: lastValidText,
                committedValue: nil
            )
        }
        if parsed < minimum {
            return DraftChangeResult(
                displayText: newText,
                lastValidText: lastValidText,
                committedValue: nil
            )
        }
        return DraftChangeResult(
            displayText: newText,
            lastValidText: newText,
            committedValue: (!commitOnSubmitOnly && parsed != currentValue) ? parsed : nil
        )
    }
}

/// Default CrossPaste unified bordered `[- | value unit | +]` counter matching Kotlin `Counter.kt` 1:1.
struct CrossPasteCounterControl: View {
    let value: Int64
    let minimum: Int64
    var maximum: Int64? = nil
    var step: Int64 = 1
    let unit: String
    var isEnabled: Bool = true
    var commitOnSubmitOnly: Bool = false
    let onChange: (Int64) -> Void

    @Environment(\.crossPasteTheme) private var theme
    @State private var draftText: String = ""
    @State private var lastValidText: String = ""
    @State private var isDecrementHovered = false
    @State private var isIncrementHovered = false
    @FocusState private var isFocused: Bool

    private static let disabledAlpha: Double = 0.38

    var body: some View {
        let contentColor = isEnabled
            ? theme.onSurface
            : theme.onSurface.opacity(Self.disabledAlpha)
        let baseIconTint = isEnabled
            ? theme.onSurfaceVariant
            : theme.onSurfaceVariant.opacity(Self.disabledAlpha)
        let stepBase = CounterControlLogic.effectiveStepBase(
            draftText: draftText,
            currentValue: value,
            minimum: minimum,
            maximum: maximum,
            commitOnSubmitOnly: commitOnSubmitOnly
        )
        let canDecrement = isEnabled
            && CounterControlLogic.canStep(current: stepBase, delta: -step, minimum: minimum, maximum: maximum)
        let canIncrement = isEnabled
            && CounterControlLogic.canStep(current: stepBase, delta: step, minimum: minimum, maximum: maximum)
        let shape = RoundedRectangle(cornerRadius: CrossPasteUISize.tiny, style: .continuous)

        HStack(spacing: 0) {
            Button {
                if let next = CounterControlLogic.steppedValue(
                    current: stepBase,
                    delta: -step,
                    minimum: minimum,
                    maximum: maximum
                ) {
                    commit(next)
                }
            } label: {
                CrossPasteIconView(.remove, size: CrossPasteUISize.medium)
                    .foregroundStyle(canDecrement ? baseIconTint : theme.onSurfaceVariant.opacity(Self.disabledAlpha))
                    .frame(width: CrossPasteUISize.xxxLarge, height: CrossPasteUISize.xxxLarge)
                    .background(isDecrementHovered && canDecrement ? theme.onSurface.opacity(0.05) : Color.clear)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .disabled(!canDecrement)
            .onHover { isDecrementHovered = $0 }
            .accessibilityLabel("Decrease")

            Rectangle()
                .fill(theme.outlineVariant)
                .frame(width: CrossPasteUISize.tiny5X, height: CrossPasteUISize.xxxLarge)

            HStack(spacing: 0) {
                TextField("", text: $draftText)
                    .textFieldStyle(.plain)
                    .font(theme.font(size: 13, weight: .medium).monospacedDigit())
                    .foregroundStyle(contentColor)
                    .multilineTextAlignment(unit.isEmpty ? .center : .trailing)
                    .frame(minWidth: CrossPasteUISize.xLarge)
                    .fixedSize(horizontal: true, vertical: false)
                    .focused($isFocused)
                    .disabled(!isEnabled)
                    .onChange(of: draftText) { _, newValue in
                        let outcome = CounterControlLogic.handleDraftChange(
                            newText: newValue,
                            lastValidText: lastValidText,
                            currentValue: value,
                            minimum: minimum,
                            maximum: maximum,
                            commitOnSubmitOnly: commitOnSubmitOnly
                        )
                        if outcome.displayText != newValue {
                            draftText = outcome.displayText
                        }
                        lastValidText = outcome.lastValidText
                        if let committed = outcome.committedValue {
                            onChange(committed)
                        }
                    }
                    .onSubmit {
                        normalizeDraftOnCommit()
                    }

                if !unit.isEmpty {
                    Text(" \(unit)")
                        .font(theme.font(size: 13, weight: .medium))
                        .foregroundStyle(contentColor)
                        .lineLimit(1)
                }
            }
            .padding(.horizontal, CrossPasteUISize.tiny)
            .frame(minWidth: CrossPasteUISize.giant, minHeight: CrossPasteUISize.xxxLarge)

            Rectangle()
                .fill(theme.outlineVariant)
                .frame(width: CrossPasteUISize.tiny5X, height: CrossPasteUISize.xxxLarge)

            Button {
                if let next = CounterControlLogic.steppedValue(
                    current: stepBase,
                    delta: step,
                    minimum: minimum,
                    maximum: maximum
                ) {
                    commit(next)
                }
            } label: {
                CrossPasteIconView(.add, size: CrossPasteUISize.medium)
                    .foregroundStyle(canIncrement ? baseIconTint : theme.onSurfaceVariant.opacity(Self.disabledAlpha))
                    .frame(width: CrossPasteUISize.xxxLarge, height: CrossPasteUISize.xxxLarge)
                    .background(isIncrementHovered && canIncrement ? theme.onSurface.opacity(0.05) : Color.clear)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .disabled(!canIncrement)
            .onHover { isIncrementHovered = $0 }
            .accessibilityLabel("Increase")
        }
        .frame(height: CrossPasteUISize.xxxLarge)
        .background(theme.surface)
        .clipShape(shape)
        .overlay(
            shape.stroke(theme.outlineVariant, lineWidth: CrossPasteUISize.tiny5X)
        )
        .onAppear {
            let text = "\(value)"
            draftText = text
            lastValidText = text
        }
        .onChange(of: value) { _, next in
            let parsedDraft = CounterControlLogic.parseLiveInput(
                draftText,
                minimum: minimum,
                maximum: maximum
            )
            if !isFocused || parsedDraft != next {
                let text = "\(next)"
                draftText = text
                lastValidText = text
            }
        }
        .onChange(of: isFocused) { _, focused in
            if !focused {
                normalizeDraftOnCommit()
            }
        }
    }

    private func normalizeDraftOnCommit() {
        if let parsed = CounterControlLogic.parseLiveInput(
            draftText,
            minimum: minimum,
            maximum: maximum
        ) {
            commit(parsed)
        } else {
            let text = "\(value)"
            draftText = text
            lastValidText = text
        }
    }

    private func commit(_ next: Int64) {
        let text = "\(next)"
        draftText = text
        lastValidText = text
        if next != value {
            onChange(next)
        }
    }
}

struct SettingCounterRow: View {
    let title: String
    var subtitle: String? = nil
    var icon: CrossPasteIcon? = nil
    var iconColor: IconColorPair? = nil
    var isSmall: Bool = true
    let value: Int64
    let minimum: Int64
    var maximum: Int64? = nil
    var step: Int64 = 1
    let unit: String
    var isEnabled: Bool = true
    var commitOnSubmitOnly: Bool = false
    let onChange: (Int64) -> Void

    @Environment(\.crossPasteTheme) private var theme

    var body: some View {
        HStack(spacing: CrossPasteUISize.medium) {
            if let icon, let iconColor {
                SettingIconBadge(icon: icon, iconColor: iconColor, isSmall: isSmall)
            }
            VStack(alignment: .leading, spacing: 3) {
                Text(title)
                    .font(theme.font(size: 14, weight: .regular))
                    .foregroundStyle(theme.onSurface)
                    .lineLimit(1)
                if let subtitle, !subtitle.isEmpty {
                    Text(subtitle)
                        .font(theme.font(size: 12, weight: .regular))
                        .foregroundStyle(theme.onSurfaceVariant)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            Spacer(minLength: CrossPasteUISize.tiny)
            CrossPasteCounterControl(
                value: value,
                minimum: minimum,
                maximum: maximum,
                step: step,
                unit: unit,
                isEnabled: isEnabled,
                commitOnSubmitOnly: commitOnSubmitOnly,
                onChange: onChange
            )
        }
        .padding(.horizontal, CrossPasteUISize.medium)
        .padding(.vertical, isSmall ? 6 : 12)
        .frame(
            minHeight: isSmall
                ? CrossPasteUISize.smallSettingRowMinHeight
                : CrossPasteUISize.settingRowMinHeight
        )
    }
}


/// Captures the backing `NSView` for a SwiftUI row so native `NSMenu.popUp` can anchor to it.
struct MenuAnchorRepresentable: NSViewRepresentable {
    let onResolve: (NSView) -> Void

    func makeNSView(context: Context) -> NSView {
        let view = NSView(frame: .zero)
        DispatchQueue.main.async {
            onResolve(view)
        }
        return view
    }

    func updateNSView(_ nsView: NSView, context: Context) {
        DispatchQueue.main.async {
            onResolve(nsView)
        }
    }
}
