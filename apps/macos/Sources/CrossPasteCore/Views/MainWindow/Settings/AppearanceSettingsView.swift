import AppKit
import CrossPasteFFI
import SwiftUI

// MARK: - Appearance (`AppearanceSettingsContentView.kt` + `ThemeSettingItem.kt` + `FontSettingItemView.kt`)

struct AppearanceSettingsView: View {
    @ObservedObject var localeStore: LocaleStore
    @ObservedObject var settingsStore: SettingsStore
    let onPreviewSearchWindowHeight: (CGFloat) -> Void
    let onEndSearchWindowHeightPreview: () -> Void

    @Environment(\.crossPasteTheme) private var theme
    @State private var sliderHeight: Double = Double(SearchWindowMetrics.defaultHeight)
    @State private var isDraggingHeight = false
    @State private var previewHideTask: Task<Void, Never>?
    @State private var fontRowAnchor: NSView?
    @State private var isFontRowHovered = false
    @State private var availableFonts: [CrossPasteFontOption] = [.systemDefault]

    private var currentFontDisplayName: String {
        CrossPasteFontResolver.displayName(forURI: settingsStore.snapshot.font)
    }

    var body: some View {
        MainWindowScrollView {
            VStack(spacing: CrossPasteUISize.tiny) {
                SettingSectionCard {
                    HStack(spacing: CrossPasteUISize.medium) {
                        SettingIconBadge(icon: .palette, iconColor: theme.iconColors.purple)
                        Text(localeStore.t("theme"))
                            .font(theme.font(size: 14, weight: .regular))
                            .foregroundStyle(theme.onSurface)
                        Spacer(minLength: CrossPasteUISize.tiny)
                        ThemeModeSlider(selectedMode: settingsStore.snapshot.themeMode) { mode in
                            settingsStore.update(SettingsPatch(themeMode: mode))
                        }
                    }
                    .padding(.horizontal, CrossPasteUISize.medium)
                    .padding(.vertical, 12)
                    .frame(minHeight: CrossPasteUISize.settingRowMinHeight)

                    SettingRowDivider()

                    fontSettingRow
                }

                SettingSectionHeader(
                    title: localeStore.t("search_window"),
                    topPadding: CrossPasteUISize.medium
                )

                SettingSectionCard {
                    HStack(spacing: CrossPasteUISize.medium) {
                        SettingIconBadge(icon: .height, iconColor: theme.iconColors.blue)
                        Text(localeStore.t("search_window_height"))
                            .font(theme.font(size: 14, weight: .regular))
                            .foregroundStyle(theme.onSurface)
                        Spacer(minLength: CrossPasteUISize.tiny)
                        NativeHeightSlider(
                            value: $sliderHeight,
                            range: Double(SearchWindowMetrics.minHeight)...Double(SearchWindowMetrics.maxHeight),
                            accentColor: NSColor(argb: theme.palette.scheme.primary),
                            onDraggingChanged: { isDragging in
                                isDraggingHeight = isDragging
                            },
                            onPreview: { roundedInt in
                                onPreviewSearchWindowHeight(CGFloat(roundedInt))
                                schedulePreviewHide()
                            },
                            onCommit: { committedInt in
                                let committed = UInt32(committedInt)
                                sliderHeight = Double(committed)
                                settingsStore.update(SettingsPatch(searchWindowHeight: committed))
                                schedulePreviewHide()
                            }
                        )
                        .frame(width: 144, height: 22)
                        Text("\(Int(sliderHeight.rounded()))")
                            .font(theme.font(size: 14).monospacedDigit())
                            .foregroundStyle(theme.onSurface)
                            .frame(width: 32, alignment: .trailing)
                    }
                    .padding(.horizontal, CrossPasteUISize.medium)
                    .padding(.vertical, 12)
                    .frame(minHeight: CrossPasteUISize.settingRowMinHeight)

                    SettingRowDivider()

                    SettingSwitchRow(
                        title: localeStore.t("search_window_animation"),
                        subtitle: localeStore.t("search_window_animation_description"),
                        icon: .animation,
                        iconColor: theme.iconColors.violet,
                        isOn: settingsStore.snapshot.enableSearchWindowAnimation
                    ) { enabled in
                        settingsStore.update(SettingsPatch(enableSearchWindowAnimation: enabled))
                    }
                }

                SettingSectionHeader(
                    title: localeStore.t("paste_panel"),
                    topPadding: CrossPasteUISize.medium
                )

                SettingSectionCard {
                    SettingSwitchRow(
                        title: localeStore.t("show_paste_panel_button"),
                        subtitle: localeStore.t("show_paste_panel_button_description"),
                        icon: .smartButton,
                        iconColor: theme.iconColors.indigo,
                        isOn: settingsStore.snapshot.showPastePanelButton
                    ) { shown in
                        settingsStore.update(SettingsPatch(showPastePanelButton: shown))
                    }

                    SettingRowDivider()

                    HStack(spacing: CrossPasteUISize.medium) {
                        SettingIconBadge(icon: .photoSizeSelectSmall, iconColor: theme.iconColors.amber)
                        Text(localeStore.t("paste_panel_button_size"))
                            .font(theme.font(size: 14, weight: .regular))
                            .foregroundStyle(theme.onSurface)
                            .lineLimit(1)
                        Spacer(minLength: CrossPasteUISize.tiny)
                        CrossPasteAnimatedSegmentedControl<PastePanelButtonSize>(
                            items: [.normal, .small],
                            selectedItem: settingsStore.snapshot.pastePanelButtonSize,
                            itemHorizontalPadding: CrossPasteUISize.small2X,
                            itemVerticalPadding: CrossPasteUISize.tiny2X,
                            label: { size in
                                switch size {
                                case .normal: return localeStore.t("paste_panel_button_size_normal")
                                case .small: return localeStore.t("paste_panel_button_size_small")
                                }
                            }
                        ) { nextSize in
                            settingsStore.update(SettingsPatch(pastePanelButtonSize: nextSize))
                        }
                    }
                    .padding(.horizontal, CrossPasteUISize.medium)
                    .padding(.vertical, 12)
                    .frame(minHeight: CrossPasteUISize.settingRowMinHeight)
                }

                SettingSectionHeader(
                    title: localeStore.t("dock"),
                    topPadding: CrossPasteUISize.medium
                )

                SettingSectionCard {
                    SettingSwitchRow(
                        title: localeStore.t("show_dock_icon"),
                        subtitle: localeStore.t("show_dock_icon_description"),
                        icon: .dock,
                        iconColor: theme.iconColors.cyan,
                        isOn: settingsStore.snapshot.showDockIcon
                    ) { showDock in
                        settingsStore.update(SettingsPatch(showDockIcon: showDock))
                    }
                }
            }
            .padding(.horizontal, CrossPasteUISize.medium)
            .padding(.bottom, CrossPasteUISize.medium)
        }
        .onAppear {
            sliderHeight = Double(settingsStore.snapshot.searchWindowHeight)
            if availableFonts.count <= 1 {
                availableFonts = CrossPasteFontResolver.selectableFonts()
            }
        }
        .onChange(of: settingsStore.snapshot.searchWindowHeight) { _, newHeight in
            if !isDraggingHeight {
                sliderHeight = Double(newHeight)
            }
        }
        .onDisappear {
            previewHideTask?.cancel()
            previewHideTask = nil
            onEndSearchWindowHeightPreview()
        }
    }

    private var fontSettingRow: some View {
        Button {
            let fonts = availableFonts.count > 1 ? availableFonts : CrossPasteFontResolver.selectableFonts()
            if availableFonts.count <= 1 {
                availableFonts = fonts
            }
            FontMenuPresenter.present(
                from: fontRowAnchor,
                fonts: fonts,
                currentFontURI: settingsStore.snapshot.font,
                isRTL: localeStore.swiftUILayoutDirection == .rightToLeft
            ) { uri in
                settingsStore.update(SettingsPatch(font: uri))
            }
        } label: {
            HStack(spacing: CrossPasteUISize.medium) {
                SettingIconBadge(icon: .fontDownload, iconColor: theme.iconColors.amber)
                Text(localeStore.t("font"))
                    .font(theme.font(size: 14, weight: .regular))
                    .foregroundStyle(theme.onSurface)
                    .lineLimit(1)
                Spacer(minLength: CrossPasteUISize.tiny)
                HStack(spacing: CrossPasteUISize.tiny3X) {
                    Text(currentFontDisplayName)
                        .font(theme.font(size: 14, weight: .regular))
                        .foregroundStyle(theme.onSurfaceVariant)
                        .lineLimit(1)
                        .truncationMode(.tail)
                        .frame(maxWidth: 144, alignment: .trailing)
                    CrossPasteIconView(.chevronRight, size: 20)
                        .foregroundStyle(theme.onSurfaceVariant)
                }
            }
            .padding(.horizontal, CrossPasteUISize.medium)
            .padding(.vertical, 12)
            .frame(minHeight: CrossPasteUISize.settingRowMinHeight)
            .background(isFontRowHovered ? theme.onSurface.opacity(0.04) : Color.clear)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .onHover { isFontRowHovered = $0 }
        .background(
            MenuAnchorRepresentable { view in
                if fontRowAnchor !== view {
                    fontRowAnchor = view
                }
            }
        )
    }

    private func schedulePreviewHide() {
        previewHideTask?.cancel()
        previewHideTask = Task { @MainActor in
            try? await Task.sleep(nanoseconds: 3_000_000_000)
            guard !Task.isCancelled else { return }
            onEndSearchWindowHeightPreview()
        }
    }
}

/// Native continuous `NSSlider` (zero tick marks, circular thumb) that steps by exact `±1`
/// integer units on arrow keys and commits immediately on non-drag input paths.
public final class ContinuousIntegerStepSlider: NSSlider {
    public private(set) var isHandlingKeyboardStep = false

    public override init(frame frameRect: NSRect) {
        super.init(frame: frameRect)
        configure()
    }

    public required init?(coder: NSCoder) {
        super.init(coder: coder)
        configure()
    }

    private func configure() {
        sliderType = .linear
        controlSize = .regular
        isContinuous = true
        numberOfTickMarks = 0
        allowsTickMarkValuesOnly = false
        altIncrementValue = 1.0
    }

    @discardableResult
    public func stepBy(_ delta: Double) -> Bool {
        let next = min(max((doubleValue + delta).rounded(), minValue), maxValue)
        guard next != doubleValue else { return false }
        isHandlingKeyboardStep = true
        defer { isHandlingKeyboardStep = false }
        doubleValue = next
        if let action {
            sendAction(action, to: target)
        }
        return true
    }

    public override func keyDown(with event: NSEvent) {
        let isRTL = userInterfaceLayoutDirection == .rightToLeft
        let delta: Double?
        switch event.keyCode {
        case 123: // Left arrow
            delta = isRTL ? 1 : -1
        case 124: // Right arrow
            delta = isRTL ? -1 : 1
        case 125: // Down arrow
            delta = -1
        case 126: // Up arrow
            delta = 1
        default:
            delta = nil
        }
        if let delta {
            _ = stepBy(delta)
            return
        }
        super.keyDown(with: event)
    }
}

private struct NativeHeightSlider: NSViewRepresentable {
    @Binding var value: Double
    let range: ClosedRange<Double>
    let accentColor: NSColor
    let onDraggingChanged: (Bool) -> Void
    let onPreview: (Int) -> Void
    let onCommit: (Int) -> Void

    func makeCoordinator() -> Coordinator {
        Coordinator(parent: self)
    }

    func makeNSView(context: Context) -> ContinuousIntegerStepSlider {
        let slider = ContinuousIntegerStepSlider(frame: .zero)
        slider.minValue = range.lowerBound
        slider.maxValue = range.upperBound
        slider.doubleValue = value
        slider.trackFillColor = accentColor
        slider.userInterfaceLayoutDirection =
            context.environment.layoutDirection == .rightToLeft ? .rightToLeft : .leftToRight
        slider.target = context.coordinator
        slider.action = #selector(Coordinator.valueChanged(_:))
        return slider
    }

    func updateNSView(_ nsView: ContinuousIntegerStepSlider, context: Context) {
        context.coordinator.parent = self
        nsView.minValue = range.lowerBound
        nsView.maxValue = range.upperBound
        nsView.trackFillColor = accentColor
        let desiredDirection: NSUserInterfaceLayoutDirection =
            context.environment.layoutDirection == .rightToLeft ? .rightToLeft : .leftToRight
        if nsView.userInterfaceLayoutDirection != desiredDirection {
            nsView.userInterfaceLayoutDirection = desiredDirection
        }
        if !context.coordinator.isDragging && abs(nsView.doubleValue - value) > 0.001 {
            nsView.doubleValue = value
            context.coordinator.lastPreviewedValue = Int(value.rounded())
        }
    }

    final class Coordinator: NSObject {
        var parent: NativeHeightSlider
        var isDragging = false
        var lastPreviewedValue: Int?

        init(parent: NativeHeightSlider) {
            self.parent = parent
            self.lastPreviewedValue = Int(parent.value.rounded())
        }

        @objc func valueChanged(_ sender: ContinuousIntegerStepSlider) {
            let rounded = Int(sender.doubleValue.rounded())
            let eventType = sender.window?.currentEvent?.type ?? NSApp.currentEvent?.type
            let draggingNow = !sender.isHandlingKeyboardStep
                && (eventType == .leftMouseDown || eventType == .leftMouseDragged)

            if draggingNow != isDragging {
                isDragging = draggingNow
                parent.onDraggingChanged(draggingNow)
            }

            if draggingNow {
                parent.value = sender.doubleValue
                if rounded != lastPreviewedValue {
                    lastPreviewedValue = rounded
                    parent.onPreview(rounded)
                }
            } else {
                sender.doubleValue = Double(rounded)
                parent.value = Double(rounded)
                if rounded != lastPreviewedValue {
                    lastPreviewedValue = rounded
                    parent.onPreview(rounded)
                }
                parent.onCommit(rounded)
            }
        }
    }
}

/// Three-position animated pill slider (Light / System / Dark) matching Kotlin `ThemeSettingItem.kt`.
struct ThemeModeSlider: View {
    let selectedMode: ThemeMode
    let onSelect: (ThemeMode) -> Void

    @Environment(\.crossPasteTheme) private var theme

    static let cellWidth: CGFloat = 46
    static let thumbHeight: CGFloat = 28
    static let trackPadding: CGFloat = 2

    private let modes: [(ThemeMode, CrossPasteIcon)] = [
        (.light, .lightMode),
        (.system, .routine),
        (.dark, .darkMode),
    ]

    private var selectedIndex: Int {
        modes.firstIndex(where: { $0.0 == selectedMode }) ?? 1
    }

    /// SwiftUI automatically mirrors `.offset(x:)` in RTL layout directions, so the offset is
    /// always positive along the leading-to-trailing axis.
    static func thumbOffsetX(for mode: ThemeMode) -> CGFloat {
        let index: Int
        switch mode {
        case .light: index = 0
        case .system: index = 1
        case .dark: index = 2
        }
        return CGFloat(index) * cellWidth
    }

    var body: some View {
        ZStack(alignment: .leading) {
            Capsule()
                .fill(theme.primary)
                .frame(width: Self.cellWidth, height: Self.thumbHeight)
                .offset(x: Self.thumbOffsetX(for: selectedMode))
                .animation(.spring(response: 0.28, dampingFraction: 0.82), value: selectedIndex)

            HStack(spacing: 0) {
                ForEach(modes, id: \.0) { mode, icon in
                    let isSelected = mode == selectedMode
                    Button {
                        onSelect(mode)
                    } label: {
                        CrossPasteIconView(icon, size: 18)
                            .foregroundStyle(isSelected ? theme.onPrimary : theme.onSurfaceVariant)
                            .animation(.easeInOut(duration: 0.2), value: isSelected)
                            .frame(width: Self.cellWidth, height: Self.thumbHeight)
                            .contentShape(Capsule())
                    }
                    .buttonStyle(.plain)
                }
            }
        }
        .padding(Self.trackPadding)
        .frame(
            width: Self.cellWidth * CGFloat(modes.count) + Self.trackPadding * 2,
            height: Self.thumbHeight + Self.trackPadding * 2
        )
        .background(
            Capsule()
                .fill(theme.surfaceContainerHighest)
        )
    }
}

