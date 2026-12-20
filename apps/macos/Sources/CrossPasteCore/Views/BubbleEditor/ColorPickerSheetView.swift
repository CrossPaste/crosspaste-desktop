import AppKit
import CrossPasteFFI
import SwiftUI

/// Native macOS color picker sheet for editing a `Color` paste item, matching Kotlin
/// `DesktopUISupport.openColorPicker` (`JColorChooser.showDialog` + `PasteContentEditor.updateColor`).
public struct ColorPickerSheetView: View {
    public let initialArgb: Int32
    @ObservedObject private var localeStore: LocaleStore
    public let onSave: (Int32) -> Void
    public let onCancel: () -> Void

    @Environment(\.crossPasteTheme) private var theme
    @State private var selectedColor: Color
    @State private var selectedArgb: Int32
    @State private var hexInput: String
    @State private var hexInputInvalid: Bool = false

    @MainActor
    public init(
        initialArgb: Int32,
        localeStore: LocaleStore? = nil,
        onSave: @escaping (Int32) -> Void,
        onCancel: @escaping () -> Void
    ) {
        self.initialArgb = initialArgb
        self._localeStore = ObservedObject(wrappedValue: localeStore ?? LocaleStore())
        self.onSave = onSave
        self.onCancel = onCancel
        self._selectedColor = State(initialValue: ColorFormatting.swiftUIColor(fromArgb: initialArgb))
        self._selectedArgb = State(initialValue: initialArgb)
        self._hexInput = State(initialValue: ColorFormatting.rgbaHexString(fromArgb: initialArgb))
    }

    public var body: some View {
        let previewStyle = CardColorAccessibility.resolveCheckerboardTextStyle(
            colorArgb: selectedArgb,
            surfaceArgb: theme.palette.ui.sectionCardBackground
        )

        VStack(alignment: .leading, spacing: 16) {
            Text(localeStore.t("color_picker"))
                .font(theme.font(size: 16, weight: .semibold))
                .foregroundStyle(theme.onSurface)

            ZStack {
                CheckerboardPatternView()
                ColorFormatting.swiftUIColor(fromArgb: selectedArgb)
                Text(ColorFormatting.rgbaHexString(fromArgb: selectedArgb))
                    .font(.system(size: 18, weight: .semibold, design: .monospaced))
                    .foregroundStyle(previewStyle.textColor)
                    .padding(.horizontal, previewStyle.badgeBackgroundColor != nil ? 10 : 0)
                    .padding(.vertical, previewStyle.badgeBackgroundColor != nil ? 4 : 0)
                    .background {
                        if let badgeBg = previewStyle.badgeBackgroundColor {
                            RoundedRectangle(cornerRadius: 6, style: .continuous)
                                .fill(badgeBg)
                        }
                    }
            }
            .frame(maxWidth: .infinity)
            .frame(height: 88)
            .clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
            .overlay(
                RoundedRectangle(cornerRadius: 10, style: .continuous)
                    .strokeBorder(theme.outlineVariant, lineWidth: 1)
            )

            HStack(spacing: 12) {
                ColorPicker(
                    selection: $selectedColor,
                    supportsOpacity: true
                ) {
                    Text(localeStore.t("color_picker"))
                        .font(theme.font(size: 13, weight: .medium))
                        .foregroundStyle(theme.onSurface)
                }
                .labelsHidden()
                .onChange(of: selectedColor) { _, newColor in
                    if let argb = RichTextAttributedAdapter.srgbArgb(from: NSColor(newColor)),
                       argb != selectedArgb
                    {
                        selectedArgb = argb
                        hexInput = ColorFormatting.rgbaHexString(fromArgb: argb)
                        hexInputInvalid = false
                    }
                }

                TextField("#RRGGBB", text: $hexInput)
                    .textFieldStyle(.roundedBorder)
                    .font(.system(size: 13, design: .monospaced))
                    .onChange(of: hexInput) { _, newValue in
                        if let parsed = ColorFormatting.parseHexColor(newValue) {
                            hexInputInvalid = false
                            if parsed != selectedArgb {
                                selectedArgb = parsed
                                selectedColor = ColorFormatting.swiftUIColor(fromArgb: parsed)
                            }
                        } else {
                            hexInputInvalid = true
                        }
                    }
                    .onSubmit {
                        commitIfValid()
                    }
            }

            HStack(spacing: 8) {
                Spacer(minLength: 0)
                Button(localeStore.t("cancel")) {
                    NSColorPanel.shared.orderOut(nil)
                    onCancel()
                }
                .keyboardShortcut(.cancelAction)

                Button(localeStore.t("save")) {
                    commitIfValid()
                }
                .buttonStyle(.borderedProminent)
                .disabled(hexInputInvalid)
                .keyboardShortcut(.defaultAction)
            }
        }
        .padding(20)
        .frame(width: 320)
        .background(theme.sectionCardBackground)
        .environment(\.layoutDirection, localeStore.swiftUILayoutDirection)
        .onDisappear {
            NSColorPanel.shared.orderOut(nil)
        }
    }

    private func commitIfValid() {
        guard !hexInputInvalid else { return }
        NSColorPanel.shared.orderOut(nil)
        if selectedArgb == initialArgb {
            onCancel()
        } else {
            onSave(selectedArgb)
        }
    }
}

private struct CheckerboardTilesShape: Shape {
    let tileSize: CGFloat
    let drawEvenTiles: Bool

    func path(in rect: CGRect) -> Path {
        guard tileSize > 0, rect.width > 0, rect.height > 0 else { return Path() }
        var path = Path()
        var row = 0
        var y: CGFloat = 0
        while y < rect.height {
            var col = 0
            var x: CGFloat = 0
            while x < rect.width {
                if (row + col).isMultiple(of: 2) == drawEvenTiles {
                    path.addRect(CGRect(x: x, y: y, width: tileSize, height: tileSize))
                }
                x += tileSize
                col += 1
            }
            y += tileSize
            row += 1
        }
        return path
    }
}

struct CheckerboardPatternView: View {
    var body: some View {
        ZStack {
            CheckerboardTilesShape(tileSize: 8, drawEvenTiles: true)
                .fill(Color.white.opacity(0.9))
            CheckerboardTilesShape(tileSize: 8, drawEvenTiles: false)
                .fill(Color.gray.opacity(0.28))
        }
        .clipped()
    }
}
