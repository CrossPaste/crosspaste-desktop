import SwiftUI

// MARK: - Shared Dialog Action Button (`DialogActionButton.kt` / `DialogButtonType.kt`)

/// Semantic button emphasis matching Kotlin `DialogButtonType`.
public enum CrossPasteDialogButtonType: Equatable, Sendable {
    /// Low emphasis borderless action (e.g., Cancel / Dismiss).
    case text
    /// High emphasis primary pill action (e.g., Confirm / Retry).
    case filled
    /// Medium emphasis tonal pill action (e.g., Browse / secondary action).
    case tonal
    /// High emphasis destructive pill action (e.g., Remove Device).
    case error
    /// Low emphasis borderless destructive action (e.g., Clear shortcut).
    case errorText
}

/// Reusable dialog action button shared across all modal dialogs and sheets so Cancel, Confirm,
/// Retry, Tonal, and Destructive actions have consistent theme-aware capsule styling.
public struct CrossPasteDialogButton: View {
    public let title: String
    public let type: CrossPasteDialogButtonType
    public var isEnabled: Bool = true
    public var isLoading: Bool = false
    public let action: () -> Void

    @Environment(\.crossPasteTheme) private var theme
    @State private var isHovered = false

    public init(
        title: String,
        type: CrossPasteDialogButtonType,
        isEnabled: Bool = true,
        isLoading: Bool = false,
        action: @escaping () -> Void
    ) {
        self.title = title
        self.type = type
        self.isEnabled = isEnabled
        self.isLoading = isLoading
        self.action = action
    }

    private var effectiveEnabled: Bool {
        isEnabled && !isLoading
    }

    private var isTextStyle: Bool {
        type == .text || type == .errorText
    }

    public var body: some View {
        Button(action: action) {
            ZStack {
                Text(title)
                    .font(theme.font(size: 14, weight: .medium))
                    .foregroundStyle(foregroundColor)
                    .lineLimit(1)
                    .opacity(isLoading ? 0 : 1)

                if isLoading {
                    ProgressView()
                        .controlSize(.small)
                        .tint(foregroundColor)
                }
            }
            .padding(.horizontal, isTextStyle ? 12 : 24)
            .frame(minWidth: isTextStyle ? 56 : 72, minHeight: 40)
            .background(
                Capsule()
                    .fill(backgroundColor)
            )
            .overlay(
                Capsule()
                    .fill(hoverOverlayColor)
            )
            .contentShape(Capsule())
        }
        .buttonStyle(DialogPressButtonStyle())
        .disabled(!effectiveEnabled)
        .onHover { hovering in
            withAnimation(.easeInOut(duration: 0.12)) {
                isHovered = hovering
            }
        }
    }

    private var backgroundColor: Color {
        switch type {
        case .text:
            return isHovered && effectiveEnabled ? theme.primary.opacity(0.08) : Color.clear
        case .errorText:
            return isHovered && effectiveEnabled ? theme.error.opacity(0.08) : Color.clear
        case .filled:
            return effectiveEnabled ? theme.primary : theme.onSurface.opacity(0.12)
        case .tonal:
            return effectiveEnabled ? theme.secondaryContainer : theme.onSurface.opacity(0.12)
        case .error:
            return effectiveEnabled ? theme.error : theme.onSurface.opacity(0.12)
        }
    }

    private var foregroundColor: Color {
        guard effectiveEnabled || isLoading else {
            return theme.onSurface.opacity(0.38)
        }
        switch type {
        case .text:
            return theme.primary
        case .errorText:
            return theme.error
        case .filled:
            return theme.onPrimary
        case .tonal:
            return theme.onSecondaryContainer
        case .error:
            return theme.onError
        }
    }

    private var hoverOverlayColor: Color {
        guard isHovered && effectiveEnabled else { return Color.clear }
        switch type {
        case .text, .errorText:
            return Color.clear
        case .filled, .error:
            return Color.white.opacity(theme.isDark ? 0.08 : 0.12)
        case .tonal:
            return theme.onSecondaryContainer.opacity(0.08)
        }
    }
}

private struct DialogPressButtonStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .scaleEffect(configuration.isPressed ? 0.97 : 1.0)
            .animation(.easeOut(duration: 0.1), value: configuration.isPressed)
    }
}

// MARK: - Shared Dialog Text & Port Fields

/// Apple-refined rounded surface text field styled with `CrossPasteTheme` tokens (matching the
/// surface/focus-ring aesthetic of `PairingV3TrustDeviceSheet` and `CurrentDeviceSheet`).
public struct CrossPasteDialogTextField<Trailing: View>: View {
    public let label: String
    public let placeholder: String
    @Binding public var text: String
    public var isMonospaced: Bool = false
    public var isDisabled: Bool = false
    public var onSubmit: (() -> Void)? = nil
    @ViewBuilder public let trailing: () -> Trailing

    @Environment(\.crossPasteTheme) private var theme
    @FocusState private var isFocused: Bool

    public init(
        label: String,
        placeholder: String,
        text: Binding<String>,
        isMonospaced: Bool = false,
        isDisabled: Bool = false,
        onSubmit: (() -> Void)? = nil,
        @ViewBuilder trailing: @escaping () -> Trailing
    ) {
        self.label = label
        self.placeholder = placeholder
        self._text = text
        self.isMonospaced = isMonospaced
        self.isDisabled = isDisabled
        self.onSubmit = onSubmit
        self.trailing = trailing
    }

    private var isFloating: Bool {
        isFocused || !text.isEmpty
    }

    public var body: some View {
        let shape = RoundedRectangle(cornerRadius: CrossPasteUISize.small2X, style: .continuous)

        HStack(spacing: CrossPasteUISize.tiny) {
            ZStack(alignment: .leading) {
                Text(label)
                    .font(theme.font(size: isFloating ? 11 : 14, weight: isFloating ? .medium : .regular))
                    .foregroundStyle(isFocused ? theme.primary : theme.onSurfaceVariant)
                    .lineLimit(1)
                    .offset(y: isFloating ? -11 : 0)
                    .allowsHitTesting(false)

                TextField(
                    "",
                    text: $text,
                    prompt: isFloating
                        ? Text(placeholder).foregroundStyle(theme.onSurfaceVariant.opacity(0.5))
                        : nil
                )
                .textFieldStyle(.plain)
                .focusEffectDisabled()
                .font(
                    isMonospaced
                        ? .system(size: 14, weight: .regular, design: .monospaced)
                        : theme.font(size: 14, weight: .regular)
                )
                .foregroundStyle(theme.onSurface)
                .focused($isFocused)
                .disabled(isDisabled)
                .offset(y: 8)
                .onSubmit {
                    onSubmit?()
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .leading)

            trailing()
        }
        .padding(.horizontal, 14)
        .frame(height: 54)
        .background(theme.surfaceContainer)
        .clipShape(shape)
        .overlay(
            shape.stroke(
                isFocused ? theme.primary : theme.outlineVariant,
                lineWidth: isFocused ? 1.5 : 1
            )
        )
        .contentShape(shape)
        .onTapGesture {
            if !isDisabled {
                isFocused = true
            }
        }
        .animation(.spring(response: 0.22, dampingFraction: 0.86), value: isFloating)
        .animation(.easeInOut(duration: 0.14), value: isFocused)
    }
}

public extension CrossPasteDialogTextField where Trailing == EmptyView {
    init(
        label: String,
        placeholder: String,
        text: Binding<String>,
        isMonospaced: Bool = false,
        isDisabled: Bool = false,
        onSubmit: (() -> Void)? = nil
    ) {
        self.init(
            label: label,
            placeholder: placeholder,
            text: text,
            isMonospaced: isMonospaced,
            isDisabled: isDisabled,
            onSubmit: onSubmit,
            trailing: { EmptyView() }
        )
    }
}

/// Port input field with integrated up/down stepper controls, matching Kotlin `PortTextField.kt`
/// ergonomics inside the unified `CrossPasteDialogTextField` style.
public struct CrossPasteDialogPortField: View {
    public let label: String
    public var placeholder: String = "13129"
    @Binding public var port: String
    public var range: ClosedRange<Int> = 1...65535
    public var isDisabled: Bool = false
    public var onSubmit: (() -> Void)? = nil

    @Environment(\.crossPasteTheme) private var theme

    public init(
        label: String,
        placeholder: String = "13129",
        port: Binding<String>,
        range: ClosedRange<Int> = 1...65535,
        isDisabled: Bool = false,
        onSubmit: (() -> Void)? = nil
    ) {
        self.label = label
        self.placeholder = placeholder
        self._port = port
        self.range = range
        self.isDisabled = isDisabled
        self.onSubmit = onSubmit
    }

    public var body: some View {
        CrossPasteDialogTextField(
            label: label,
            placeholder: placeholder,
            text: $port,
            isMonospaced: true,
            isDisabled: isDisabled,
            onSubmit: onSubmit
        ) {
            VStack(spacing: 0) {
                PortStepperChevronButton(
                    systemImage: "chevron.up",
                    isEnabled: !isDisabled && canIncrement
                ) {
                    stepPort(by: 1)
                }

                PortStepperChevronButton(
                    systemImage: "chevron.down",
                    isEnabled: !isDisabled && canDecrement
                ) {
                    stepPort(by: -1)
                }
            }
            .padding(.trailing, -4)
        }
        .onChange(of: port) { _, next in
            let filtered = Self.sanitizePortInput(next)
            if filtered != next {
                port = filtered
            }
        }
    }

    private var currentNumericValue: Int? {
        Int(port.trimmingCharacters(in: .whitespaces))
    }

    private var canIncrement: Bool {
        guard let current = currentNumericValue else { return true }
        return current < range.upperBound
    }

    private var canDecrement: Bool {
        guard let current = currentNumericValue else { return false }
        return current > range.lowerBound
    }

    private func stepPort(by delta: Int) {
        guard let current = currentNumericValue else {
            let fallback = Int(placeholder) ?? range.lowerBound
            port = String(min(max(fallback, range.lowerBound), range.upperBound))
            return
        }
        let next = min(max(current + delta, range.lowerBound), range.upperBound)
        port = String(next)
    }

    /// Filters non-digit characters and limits length to 5 digits without rewriting out-of-range
    /// numbers into a different valid port; callers validate the numeric value before submitting.
    public static func sanitizePortInput(_ raw: String) -> String {
        String(raw.filter(\.isNumber).prefix(5))
    }
}

private struct PortStepperChevronButton: View {
    let systemImage: String
    let isEnabled: Bool
    let action: () -> Void

    @Environment(\.crossPasteTheme) private var theme
    @State private var isHovered = false

    var body: some View {
        Button(action: action) {
            Image(systemName: systemImage)
                .font(.system(size: 9, weight: .semibold))
                .foregroundStyle(
                    isEnabled ? theme.onSurfaceVariant : theme.onSurface.opacity(0.25)
                )
                .frame(width: 24, height: 18)
                .background(
                    RoundedRectangle(cornerRadius: 4, style: .continuous)
                        .fill(isHovered && isEnabled ? theme.onSurface.opacity(0.08) : Color.clear)
                )
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(!isEnabled)
        .onHover { isHovered = $0 }
    }
}
