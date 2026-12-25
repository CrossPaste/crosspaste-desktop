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
        HStack(spacing: CrossPasteUISize.tiny3X) {
            Text(title)
                .font(theme.font(size: 14, weight: .semibold))
                .foregroundStyle(theme.sectionTitleColor)
            if let infoTooltip, !infoTooltip.isEmpty {
                SectionInfoBadge(tooltip: infoTooltip)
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
    @State private var isHovered = false
    @State private var isPopoverPresented = false

    var body: some View {
        let isHighlighted = isHovered || isPopoverPresented
        Button {
            isPopoverPresented.toggle()
        } label: {
            CrossPasteIconView(.info, size: 14)
                .foregroundStyle(
                    isHighlighted
                        ? theme.sectionTitleColor
                        : theme.sectionTitleColor.opacity(0.75)
                )
                .frame(width: 20, height: 20)
                .background(
                    Circle()
                        .fill(isHighlighted ? theme.onSurface.opacity(0.06) : Color.clear)
                )
                .contentShape(Circle())
        }
        .buttonStyle(.plain)
        .onHover { isHovered = $0 }
        .help(tooltip)
        .accessibilityLabel(tooltip)
        .popover(isPresented: $isPopoverPresented, arrowEdge: .bottom) {
            Text(tooltip)
                .font(theme.font(size: 12, weight: .regular))
                .foregroundStyle(theme.onSurface)
                .multilineTextAlignment(.leading)
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: 260, alignment: .leading)
                .padding(.horizontal, 12)
                .padding(.vertical, 10)
                .preferredColorScheme(theme.colorScheme)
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
