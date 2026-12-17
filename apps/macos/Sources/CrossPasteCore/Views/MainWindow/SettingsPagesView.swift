import AppKit
import CrossPasteFFI
import SwiftUI
import UniformTypeIdentifiers

// MARK: - Shared Setting Building Blocks (Kotlin `Settings.kt`, `Settings.desktop.kt`, `SectionHeader.kt` parity)

struct SettingSectionHeader: View {
    let title: String
    var topPadding: CGFloat = 0

    @Environment(\.crossPasteTheme) private var theme

    var body: some View {
        HStack {
            Text(title)
                .font(theme.font(size: 14, weight: .semibold))
                .foregroundStyle(theme.sectionTitleColor)
            Spacer()
        }
        .padding(.top, topPadding)
        .padding(.horizontal, CrossPasteUISize.tiny)
        .padding(.bottom, CrossPasteUISize.tiny3X)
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

private struct SettingNavRow: View {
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

// MARK: - Settings Root (`SettingsContentView.kt` + `MainSettingsContentView.kt` + `ClipboardSettingsEntryView.kt`)

struct SettingsRootView: View {
    @ObservedObject var localeStore: LocaleStore
    @ObservedObject var settingsStore: SettingsStore
    @ObservedObject var router: MainWindowRouter

    @Environment(\.crossPasteTheme) private var theme
    @State private var languageRowAnchor: NSView?

    private var currentLanguageDisplayName: String {
        if let info = localeStore.supportedLocales.first(where: { $0.code == localeStore.snapshot.locale }) {
            return info.displayName
        }
        return localeStore.t("current_language")
    }

    var body: some View {
        MainWindowScrollView {
            VStack(spacing: CrossPasteUISize.tiny) {
                SettingSectionHeader(title: localeStore.t("general"))

                SettingSectionCard {
                    languageRow
                    SettingRowDivider()
                    SettingNavRow(
                        title: localeStore.t("appearance_settings"),
                        subtitle: localeStore.t("appearance_settings_desc"),
                        icon: .palette,
                        iconColor: theme.iconColors.purple
                    ) {
                        router.navigate(to: .appearanceSettings)
                    }
                    SettingRowDivider()
                    SettingSwitchRow(
                        title: localeStore.t("launch_at_startup"),
                        icon: .rocketLaunch,
                        iconColor: theme.iconColors.rose,
                        isOn: settingsStore.snapshot.enableAutoStartUp
                    ) { enabled in
                        settingsStore.update(SettingsPatch(enableAutoStartUp: enabled))
                    }
                    SettingRowDivider()
                    SettingSwitchRow(
                        title: localeStore.t("auto_download_update"),
                        icon: .download,
                        iconColor: theme.iconColors.green,
                        isOn: settingsStore.snapshot.autoDownloadUpdate
                    ) { enabled in
                        settingsStore.update(SettingsPatch(autoDownloadUpdate: enabled))
                    }
                    SettingRowDivider()
                    SettingNavRow(
                        title: localeStore.t("about"),
                        subtitle: "v\(settingsStore.snapshot.appVersion)",
                        icon: .info,
                        iconColor: theme.iconColors.blue
                    ) {
                        router.navigate(to: .about)
                    }
                }

                SettingSectionHeader(
                    title: localeStore.t("pasteboard"),
                    topPadding: CrossPasteUISize.medium
                )

                SettingSectionCard {
                    SettingNavRow(
                        title: localeStore.t("pasteboard_settings"),
                        subtitle: localeStore.t("pasteboard_settings_desc"),
                        icon: .contentPaste,
                        iconColor: theme.iconColors.indigo
                    ) {
                        router.navigate(to: .pasteboardSettings)
                    }
                    SettingRowDivider()
                    SettingNavRow(
                        title: localeStore.t("network_settings"),
                        subtitle: localeStore.t("network_settings_desc"),
                        icon: .sync,
                        iconColor: theme.iconColors.green
                    ) {
                        router.navigate(to: .networkSettings)
                    }
                    SettingRowDivider()
                    SettingNavRow(
                        title: localeStore.t("storage_settings"),
                        subtitle: localeStore.t("storage_settings_desc"),
                        icon: .storage,
                        iconColor: theme.iconColors.amber
                    ) {
                        router.navigate(to: .storageSettings)
                    }
                }
            }
            .padding(.horizontal, CrossPasteUISize.medium)
            .padding(.bottom, CrossPasteUISize.medium)
        }
    }

    /// 1:1 visual match with Kotlin `LanguageSettingItemView.kt`: a standard list row with
    /// indigo icon badge, current language subtitle, and trailing chevron that opens a native
    /// `NSMenu` anchored to the row.
    private var languageRow: some View {
        SettingNavRow(
            title: localeStore.t("language"),
            subtitle: currentLanguageDisplayName,
            icon: .language,
            iconColor: theme.iconColors.indigo
        ) {
            LanguageMenuPresenter.present(
                from: languageRowAnchor,
                locales: localeStore.supportedLocales,
                currentLocale: localeStore.snapshot.locale,
                isRTL: localeStore.swiftUILayoutDirection == .rightToLeft
            ) { code in
                _ = try? localeStore.setLocale(code)
            }
        }
        .background(
            MenuAnchorRepresentable { view in
                if languageRowAnchor !== view {
                    languageRowAnchor = view
                }
            }
        )
    }
}

/// Captures the backing `NSView` for a SwiftUI row so native `NSMenu.popUp` can anchor to it.
private struct MenuAnchorRepresentable: NSViewRepresentable {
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

/// Builds and presents the native macOS locale selection `NSMenu` anchored to the Language row.
@MainActor
public enum LanguageMenuPresenter {
    private final class MenuTarget: NSObject {
        let onSelect: (String) -> Void

        init(onSelect: @escaping (String) -> Void) {
            self.onSelect = onSelect
        }

        @objc func handleSelect(_ sender: NSMenuItem) {
            guard let code = sender.representedObject as? String else { return }
            onSelect(code)
        }
    }

    public static func buildMenu(
        locales: [LocaleInfo],
        currentLocale: String,
        onSelect: @escaping (String) -> Void
    ) -> (menu: NSMenu, target: AnyObject) {
        let target = MenuTarget(onSelect: onSelect)
        let menu = NSMenu()
        menu.autoenablesItems = false
        for info in locales {
            let item = NSMenuItem(
                title: info.displayName,
                action: #selector(MenuTarget.handleSelect(_:)),
                keyEquivalent: ""
            )
            item.target = target
            item.representedObject = info.code
            item.state = info.code == currentLocale ? .on : .off
            menu.addItem(item)
        }
        return (menu, target)
    }

    /// Computes the top-left origin in `anchorBounds` coordinates so the menu opens downward
    /// below the language row, aligned to its trailing edge (right in LTR, left in RTL).
    public static func popupOrigin(
        anchorBounds: NSRect,
        isFlipped: Bool,
        menuWidth: CGFloat,
        isRTL: Bool
    ) -> NSPoint {
        let effectiveWidth = menuWidth > 0 ? menuWidth : 120
        let edgeInset = CrossPasteUISize.tiny
        let x: CGFloat = isRTL
            ? anchorBounds.minX + edgeInset
            : max(anchorBounds.minX + edgeInset, anchorBounds.maxX - effectiveWidth - edgeInset)
        let y: CGFloat = isFlipped ? anchorBounds.maxY : anchorBounds.minY
        return NSPoint(x: x, y: y)
    }

    public static func present(
        from anchorView: NSView?,
        locales: [LocaleInfo],
        currentLocale: String,
        isRTL: Bool,
        onSelect: @escaping (String) -> Void
    ) {
        let (menu, target) = buildMenu(
            locales: locales,
            currentLocale: currentLocale,
            onSelect: onSelect
        )
        withExtendedLifetime(target) {
            if let anchorView, anchorView.window != nil {
                menu.update()
                let origin = popupOrigin(
                    anchorBounds: anchorView.bounds,
                    isFlipped: anchorView.isFlipped,
                    menuWidth: menu.size.width,
                    isRTL: isRTL
                )
                // Pass `positioning: nil` so the menu opens downward from `origin` below the
                // row instead of shifting upward to center the checked locale (which overflows
                // past the top of the window for locales near the bottom of the list).
                menu.popUp(positioning: nil, at: origin, in: anchorView)
            } else {
                menu.popUp(positioning: nil, at: NSEvent.mouseLocation, in: nil)
            }
        }
    }
}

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

// MARK: - Pasteboard / Recording (`PasteboardSettingsContentView.kt` + `DesktopPasteboardSettingsContentView.kt`)

/// Plays native macOS system sounds matching Kotlin `DesktopSoundService.kt` (`Glass` / `Pop`).
@MainActor
enum PasteboardSoundPlayer {
    static func playToggleListening(enabled: Bool) {
        let name = NSSound.Name(enabled ? "Glass" : "Pop")
        NSSound(named: name)?.play()
    }
}

struct PasteboardSettingsView: View {
    @ObservedObject var localeStore: LocaleStore
    @ObservedObject var settingsStore: SettingsStore
    @ObservedObject var router: MainWindowRouter

    @Environment(\.crossPasteTheme) private var theme

    var body: some View {
        let s = settingsStore.snapshot
        MainWindowScrollView {
            VStack(spacing: CrossPasteUISize.tiny) {
                SettingSectionHeader(title: localeStore.t("recording"))

                SettingSectionCard {
                    SettingSwitchRow(
                        title: localeStore.t("clipboard_monitoring"),
                        icon: .contentPaste,
                        iconColor: theme.iconColors.blue,
                        isOn: s.enablePasteboardListening
                    ) { enabled in
                        if settingsStore.update(SettingsPatch(enablePasteboardListening: enabled)),
                           s.enableSoundEffect
                        {
                            PasteboardSoundPlayer.playToggleListening(enabled: enabled)
                        }
                    }

                    SettingRowDivider()

                    SettingSwitchRow(
                        title: localeStore.t("url_preview"),
                        subtitle: localeStore.t("url_preview_desc"),
                        subtitleLineLimit: 1,
                        icon: .link,
                        iconColor: theme.iconColors.indigo,
                        isOn: s.enableUrlPreview
                    ) { enabled in
                        settingsStore.update(SettingsPatch(enableUrlPreview: enabled))
                    }

                    SettingRowDivider()

                    SettingSwitchRow(
                        title: localeStore.t("sound_effect"),
                        icon: .musicNote,
                        iconColor: theme.iconColors.red,
                        isOn: s.enableSoundEffect
                    ) { enabled in
                        settingsStore.update(SettingsPatch(enableSoundEffect: enabled))
                    }

                    SettingRowDivider()

                    SettingNavRow(
                        title: localeStore.t("source_control_settings"),
                        subtitle: localeStore.t("source_control_settings_desc"),
                        icon: .block,
                        iconColor: theme.iconColors.red
                    ) {
                        router.navigate(to: .sourceControl)
                    }
                }

                SettingSectionHeader(
                    title: localeStore.t("pasting"),
                    topPadding: CrossPasteUISize.medium
                )

                SettingSectionCard {
                    SettingSwitchRow(
                        title: localeStore.t("paste_primary_type_only"),
                        subtitle: localeStore.t("paste_primary_type_only_desc"),
                        subtitleLineLimit: 1,
                        icon: .stacks,
                        iconColor: theme.iconColors.amber,
                        isOn: s.pastePrimaryTypeOnly
                    ) { enabled in
                        settingsStore.update(SettingsPatch(pastePrimaryTypeOnly: enabled))
                    }
                }
            }
            .padding(.horizontal, CrossPasteUISize.medium)
            .padding(.bottom, CrossPasteUISize.medium)
        }
    }
}

// MARK: - Source Control (`SourceControlContentView.kt` + `SourceExclusionPatternsSection.kt` + `SourceExclusionPickerDialog.kt`)

/// Resolves macOS `.app` bundle localized names and running regular application names for the
/// clipboard source exclusion picker, mirroring Kotlin `MacAppWindowManager.kt`.
public enum MacAppSourceResolver {
    public static func runningAppNames() -> [String] {
        var names: Set<String> = []
        for app in NSWorkspace.shared.runningApplications {
            guard app.activationPolicy == .regular,
                  let name = app.localizedName?.trimmingCharacters(in: .whitespacesAndNewlines),
                  !name.isEmpty
            else { continue }
            names.insert(name)
        }
        return names.sorted()
    }

    public static func resolveAppSource(
        at url: URL,
        preferredLanguages: [String]? = nil
    ) -> String? {
        guard url.pathExtension.caseInsensitiveCompare("app") == .orderedSame else {
            return nil
        }

        let standardizedURL = url.standardizedFileURL
        let bundle = Bundle(url: standardizedURL)
        let bundleId = bundle?.bundleIdentifier

        // 1. Prefer the live `NSRunningApplication.localizedName` so the saved exclusion matches
        //    `NSWorkspace.shared.frontmostApplication?.localizedName` byte-for-byte.
        if preferredLanguages == nil {
            for app in NSWorkspace.shared.runningApplications {
                let matchesURL = app.bundleURL?.standardizedFileURL == standardizedURL
                let matchesId = bundleId != nil && app.bundleIdentifier == bundleId
                if (matchesURL || matchesId),
                   let name = nonEmptyTrimmed(app.localizedName)
                {
                    return name
                }
            }
        }

        let languages = preferredLanguages
            ?? UserDefaults.standard.stringArray(forKey: "AppleLanguages")
            ?? Locale.preferredLanguages

        // 2. For closed apps, resolve the OS-preferred localization directly from the bundle's
        //    `InfoPlist.loctable` (modern macOS system / Xcode 15+ apps) or `<lang>.lproj/InfoPlist.strings`.
        if let bundle {
            if let name = localizedNameFromLoctable(in: bundle, preferredLanguages: languages) {
                return name
            }
            if let name = localizedNameFromLproj(in: bundle, preferredLanguages: languages) {
                return name
            }
            if let name = nonEmptyTrimmed(bundle.localizedInfoDictionary?["CFBundleDisplayName"] as? String)
                ?? nonEmptyTrimmed(bundle.infoDictionary?["CFBundleDisplayName"] as? String)
                ?? nonEmptyTrimmed(bundle.localizedInfoDictionary?["CFBundleName"] as? String)
                ?? nonEmptyTrimmed(bundle.infoDictionary?["CFBundleName"] as? String)
            {
                return name
            }
        }

        return nonEmptyTrimmed(url.deletingPathExtension().lastPathComponent)
    }

    private static func nonEmptyTrimmed(_ value: String?) -> String? {
        guard let trimmed = value?.trimmingCharacters(in: .whitespacesAndNewlines),
              !trimmed.isEmpty
        else { return nil }
        return trimmed
    }

    private static func localizedNameFromLoctable(
        in bundle: Bundle,
        preferredLanguages: [String]
    ) -> String? {
        guard let locURL = bundle.url(forResource: "InfoPlist", withExtension: "loctable"),
              let table = NSDictionary(contentsOf: locURL) as? [String: Any]
        else { return nil }
        let available = Array(table.keys)
        let ordered = Bundle.preferredLocalizations(from: available, forPreferences: preferredLanguages)
        for lang in ordered {
            if let entries = table[lang] as? [String: Any],
               let name = nonEmptyTrimmed(entries["CFBundleDisplayName"] as? String)
                ?? nonEmptyTrimmed(entries["CFBundleName"] as? String)
            {
                return name
            }
        }
        return nil
    }

    private static func localizedNameFromLproj(
        in bundle: Bundle,
        preferredLanguages: [String]
    ) -> String? {
        let ordered = Bundle.preferredLocalizations(
            from: bundle.localizations,
            forPreferences: preferredLanguages
        )
        for lang in ordered {
            guard let plistURL = bundle.url(
                forResource: "InfoPlist",
                withExtension: "strings",
                subdirectory: nil,
                localization: lang
            ),
                let dict = NSDictionary(contentsOf: plistURL) as? [String: Any]
            else { continue }
            if let name = nonEmptyTrimmed(dict["CFBundleDisplayName"] as? String)
                ?? nonEmptyTrimmed(dict["CFBundleName"] as? String)
            {
                return name
            }
        }
        return nil
    }

    public static func mergedCandidates(
        historySources: [String],
        runningApps: [String],
        exclusions: [String]
    ) -> [String] {
        let excludedSet = Set(exclusions)
        let combined = Set(historySources).union(runningApps)
        return combined
            .filter { !$0.isEmpty && !excludedSet.contains($0) }
            .sorted()
    }

    public static func resolveAppIcon(for source: String, cachedPath: String?) -> NSImage? {
        if let cachedPath, let image = NSImage(contentsOfFile: cachedPath) {
            return image
        }
        if let running = NSWorkspace.shared.runningApplications.first(where: { $0.localizedName == source }),
           let icon = running.icon
        {
            return icon
        }
        let candidatePaths = [
            "/Applications/\(source).app",
            "/System/Applications/\(source).app",
            "/System/Applications/Utilities/\(source).app",
        ]
        for path in candidatePaths where FileManager.default.fileExists(atPath: path) {
            return NSWorkspace.shared.icon(forFile: path)
        }
        return nil
    }
}

struct SourceControlView: View {
    @ObservedObject var localeStore: LocaleStore
    @ObservedObject var settingsStore: SettingsStore

    @Environment(\.crossPasteTheme) private var theme
    @State private var patternInput: String = ""
    @State private var showPicker = false

    private var canSubmitPattern: Bool {
        !patternInput.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }

    var body: some View {
        let s = settingsStore.snapshot
        MainWindowScrollView {
            VStack(spacing: CrossPasteUISize.tiny) {
                // Card 1: Add app to exclusion list
                SettingSectionCard {
                    HStack(spacing: CrossPasteUISize.medium) {
                        SettingIconBadge(icon: .add, iconColor: theme.iconColors.green)
                        VStack(alignment: .leading, spacing: 3) {
                            Text(localeStore.t("source_exclusion_add_app"))
                                .font(theme.font(size: 14, weight: .regular))
                                .foregroundStyle(theme.onSurface)
                                .lineLimit(1)
                            Text(localeStore.t("source_exclusion_add_app_desc"))
                                .font(theme.font(size: 12, weight: .regular))
                                .foregroundStyle(theme.onSurfaceVariant)
                                .lineLimit(1)
                                .truncationMode(.tail)
                        }
                        Spacer(minLength: CrossPasteUISize.tiny)
                        Button {
                            showPicker = true
                        } label: {
                            Text(localeStore.t("add"))
                                .font(theme.font(size: 12, weight: .medium))
                                .foregroundStyle(theme.onSecondaryContainer)
                                .padding(.horizontal, 12)
                                .frame(height: 28)
                                .background(
                                    Capsule()
                                        .fill(theme.secondaryContainer)
                                )
                        }
                        .buttonStyle(.plain)
                    }
                    .padding(.horizontal, CrossPasteUISize.medium)
                    .padding(.vertical, 12)
                    .frame(minHeight: CrossPasteUISize.settingRowMinHeight)
                }

                // Card 2: Substring match rules (`SourceExclusionPatternsSection.kt`)
                SettingSectionCard {
                    HStack(spacing: CrossPasteUISize.medium) {
                        SettingIconBadge(icon: .search, iconColor: theme.iconColors.blue)
                        VStack(alignment: .leading, spacing: 3) {
                            Text(localeStore.t("source_exclusion_patterns"))
                                .font(theme.font(size: 14, weight: .regular))
                                .foregroundStyle(theme.onSurface)
                                .lineLimit(1)
                            Text(localeStore.t("source_exclusion_patterns_desc"))
                                .font(theme.font(size: 12, weight: .regular))
                                .foregroundStyle(theme.onSurfaceVariant)
                                .lineLimit(1)
                                .truncationMode(.tail)
                        }
                        Spacer(minLength: 0)
                    }
                    .padding(.horizontal, CrossPasteUISize.medium)
                    .padding(.vertical, 12)
                    .frame(minHeight: CrossPasteUISize.settingRowMinHeight)

                    HStack(spacing: CrossPasteUISize.medium) {
                        TextField(
                            localeStore.t("source_exclusion_pattern_hint"),
                            text: $patternInput
                        )
                        .textFieldStyle(.roundedBorder)
                        .font(theme.font(size: 13))
                        .onSubmit {
                            submitPattern()
                        }

                        Button {
                            submitPattern()
                        } label: {
                            Text(localeStore.t("add"))
                                .font(theme.font(size: 12, weight: .medium))
                                .foregroundStyle(
                                    canSubmitPattern
                                        ? theme.onSecondaryContainer
                                        : theme.onSurface.opacity(0.38)
                                )
                                .padding(.horizontal, 12)
                                .frame(height: 28)
                                .background(
                                    Capsule()
                                        .fill(
                                            canSubmitPattern
                                                ? theme.secondaryContainer
                                                : theme.onSurface.opacity(0.08)
                                        )
                                )
                        }
                        .buttonStyle(.plain)
                        .disabled(!canSubmitPattern)
                    }
                    .padding(.leading, CrossPasteUISize.settingDividerLeadingInset)
                    .padding(.trailing, CrossPasteUISize.medium)
                    .padding(.bottom, CrossPasteUISize.medium)

                    ForEach(s.sourceExclusionPatterns, id: \.self) { pattern in
                        SettingRowDivider()
                        HStack(spacing: CrossPasteUISize.medium) {
                            CrossPasteIconView(.search, size: 18)
                                .foregroundStyle(theme.onSurfaceVariant)
                                .frame(width: 24, height: 24)
                            Text(pattern)
                                .font(theme.font(size: 14))
                                .foregroundStyle(theme.onSurface)
                                .lineLimit(1)
                                .truncationMode(.tail)
                            Spacer(minLength: CrossPasteUISize.tiny)
                            SourceRemovalButton(
                                tooltip: localeStore.t("source_exclusion_remove")
                            ) {
                                settingsStore.removeSourceExclusionPattern(pattern)
                            }
                        }
                        .padding(.horizontal, CrossPasteUISize.medium)
                        .padding(.vertical, CrossPasteUISize.tiny)
                    }
                }

                // Card 3: Excluded apps list
                if s.sourceExclusions.isEmpty {
                    Text(localeStore.t("source_exclusion_empty"))
                        .font(theme.font(size: 13))
                        .foregroundStyle(theme.onSurfaceVariant)
                        .multilineTextAlignment(.center)
                        .frame(maxWidth: .infinity)
                        .padding(CrossPasteUISize.medium)
                } else {
                    SettingSectionCard {
                        ForEach(Array(s.sourceExclusions.enumerated()), id: \.element) { index, source in
                            if index > 0 {
                                SettingRowDivider()
                            }
                            HStack(spacing: CrossPasteUISize.medium) {
                                SourceExclusionAppIcon(
                                    source: source,
                                    cachedPath: settingsStore.resolveSourceIconPath(for: source),
                                    size: 28
                                )
                                Text(source)
                                    .font(theme.font(size: 14))
                                    .foregroundStyle(theme.onSurface)
                                    .lineLimit(1)
                                    .truncationMode(.tail)
                                Spacer(minLength: CrossPasteUISize.tiny)
                                SourceRemovalButton(
                                    tooltip: localeStore.t("source_exclusion_remove")
                                ) {
                                    settingsStore.removeSourceExclusion(source)
                                }
                            }
                            .padding(.horizontal, CrossPasteUISize.medium)
                            .padding(.vertical, CrossPasteUISize.tiny)
                        }
                    }
                }
            }
            .padding(.horizontal, CrossPasteUISize.medium)
            .padding(.bottom, CrossPasteUISize.medium)
        }
        .sheet(isPresented: $showPicker) {
            SourceExclusionPickerSheet(
                localeStore: localeStore,
                settingsStore: settingsStore,
                exclusions: s.sourceExclusions,
                onPick: { source in
                    settingsStore.addSourceExclusion(source)
                    showPicker = false
                },
                onBrowse: {
                    showPicker = false
                    browseForApp()
                },
                onDismiss: {
                    showPicker = false
                }
            )
            .environment(\.crossPasteTheme, theme)
            .environment(\.layoutDirection, localeStore.swiftUILayoutDirection)
            .environment(\.colorScheme, theme.colorScheme)
            .preferredColorScheme(theme.colorScheme)
        }
    }

    private func submitPattern() {
        guard canSubmitPattern else { return }
        _ = settingsStore.addSourceExclusionPattern(patternInput)
        patternInput = ""
    }

    private func browseForApp() {
        let panel = NSOpenPanel()
        panel.canChooseFiles = true
        panel.canChooseDirectories = false
        panel.allowsMultipleSelection = false
        panel.allowedContentTypes = [.applicationBundle]
        panel.directoryURL = URL(fileURLWithPath: "/Applications", isDirectory: true)
        guard panel.runModal() == .OK, let url = panel.url else { return }
        if let source = MacAppSourceResolver.resolveAppSource(at: url) {
            settingsStore.addSourceExclusion(source)
        } else {
            settingsStore.lastErrorMessage = localeStore.t("source_exclusion_add_app_invalid_desc")
        }
    }
}

private struct SourceRemovalButton: View {
    let tooltip: String
    let action: () -> Void

    @Environment(\.crossPasteTheme) private var theme

    var body: some View {
        Button(action: action) {
            CrossPasteIconView(.remove, size: 16)
                .foregroundStyle(theme.onErrorContainer)
                .frame(width: 28, height: 28)
                .background(
                    Circle()
                        .fill(theme.errorContainer)
                )
        }
        .buttonStyle(.plain)
        .help(tooltip)
    }
}

private struct SourceExclusionAppIcon: View {
    let source: String
    let cachedPath: String?
    let size: CGFloat

    @Environment(\.crossPasteTheme) private var theme

    var body: some View {
        if let nsImage = MacAppSourceResolver.resolveAppIcon(for: source, cachedPath: cachedPath) {
            Image(nsImage: nsImage)
                .resizable()
                .interpolation(.high)
                .aspectRatio(contentMode: .fit)
                .frame(width: size, height: size)
                .clipShape(RoundedRectangle(cornerRadius: 6, style: .continuous))
        } else {
            ZStack {
                RoundedRectangle(cornerRadius: 6, style: .continuous)
                    .fill(theme.surfaceContainerHighest)
                    .frame(width: size, height: size)
                CrossPasteIconView(.desktopWindows, size: size * 0.6)
                    .foregroundStyle(theme.onSurfaceVariant)
            }
        }
    }
}

private struct SourceExclusionPickerSheet: View {
    @ObservedObject var localeStore: LocaleStore
    @ObservedObject var settingsStore: SettingsStore
    let exclusions: [String]
    let onPick: (String) -> Void
    let onBrowse: () -> Void
    let onDismiss: () -> Void

    @Environment(\.crossPasteTheme) private var theme
    @State private var candidates: [String]? = nil

    var body: some View {
        VStack(alignment: .leading, spacing: CrossPasteUISize.medium) {
            HStack(spacing: CrossPasteUISize.medium) {
                CrossPasteIconView(.add, size: 22)
                    .foregroundStyle(theme.primary)
                Text(localeStore.t("source_exclusion_pick_title"))
                    .font(theme.font(size: 18, weight: .semibold))
                    .foregroundStyle(theme.onSurface)
            }

            Text(localeStore.t("source_exclusion_pick_desc"))
                .font(theme.font(size: 13))
                .foregroundStyle(theme.onSurfaceVariant)

            Group {
                if let list = candidates {
                    if list.isEmpty {
                        Text(localeStore.t("source_exclusion_no_candidates"))
                            .font(theme.font(size: 13))
                            .foregroundStyle(theme.onSurfaceVariant)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .padding(.vertical, CrossPasteUISize.tiny)
                    } else {
                        ScrollView {
                            LazyVStack(spacing: 0) {
                                ForEach(list, id: \.self) { source in
                                    SourceCandidateRow(
                                        source: source,
                                        cachedPath: settingsStore.resolveSourceIconPath(for: source)
                                    ) {
                                        onPick(source)
                                    }
                                }
                            }
                        }
                        .frame(maxHeight: 240)
                        .background(
                            RoundedRectangle(cornerRadius: 10, style: .continuous)
                                .fill(theme.surfaceContainerHigh)
                        )
                    }
                } else {
                    HStack {
                        Spacer()
                        ProgressView()
                            .controlSize(.small)
                        Spacer()
                    }
                    .padding(.vertical, CrossPasteUISize.medium)
                }
            }

            HStack(spacing: CrossPasteUISize.tiny) {
                Spacer()
                CrossPasteDialogButton(
                    title: localeStore.t("cancel"),
                    type: .text,
                    action: onDismiss
                )

                CrossPasteDialogButton(
                    title: localeStore.t("source_exclusion_browse"),
                    type: .tonal,
                    action: onBrowse
                )
            }
        }
        .padding(20)
        .frame(width: 380)
        .background(theme.contentBackground)
        .onAppear {
            let history = settingsStore.distinctPasteSources()
            let running = MacAppSourceResolver.runningAppNames()
            candidates = MacAppSourceResolver.mergedCandidates(
                historySources: history,
                runningApps: running,
                exclusions: exclusions
            )
        }
    }
}

private struct SourceCandidateRow: View {
    let source: String
    let cachedPath: String?
    let onTap: () -> Void

    @Environment(\.crossPasteTheme) private var theme
    @State private var isHovered = false

    var body: some View {
        Button(action: onTap) {
            HStack(spacing: CrossPasteUISize.medium) {
                SourceExclusionAppIcon(source: source, cachedPath: cachedPath, size: 28)
                Text(source)
                    .font(theme.font(size: 14))
                    .foregroundStyle(theme.onSurface)
                    .lineLimit(1)
                    .truncationMode(.tail)
                Spacer(minLength: 0)
            }
            .padding(.horizontal, CrossPasteUISize.medium)
            .padding(.vertical, CrossPasteUISize.tiny)
            .background(isHovered ? theme.onSurface.opacity(0.06) : Color.clear)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .onHover { isHovered = $0 }
    }
}

// MARK: - Network / Sync (`NetworkSettingsContentView.kt` & `DesktopNetworkSettingsContentView.kt`)

/// 1:1 metadata for Sync Settings rows matching Kotlin `NetworkSettingsContentView.kt` & `PasteTypeExt.kt`.
public enum SyncSettingsSpec {
    /// Minimum allowed `maxSyncFileSize` (MB), matching Kotlin `Counter(rule = { it >= 0 })`
    /// with no artificial UI upper cap so stored/CLI values display verbatim.
    public static let minSyncFileSizeMib: Int64 = 0

    /// Formats the sync listener port matching Kotlin `if (config.port <= 0) "unknown" else config.port.toString()`.
    public static func formatPort(_ port: UInt16, unknownLabel: String) -> String {
        port == 0 ? unknownLabel : "\(port)"
    }

    public enum ContentTypeKind: Equatable, Sendable {
        case text
        case url
        case html
        case rtf
        case image
        case file
        case color
    }

    public struct ContentTypeItem: Equatable, Sendable {
        public let kind: ContentTypeKind
        public let localizationKey: String
        public let icon: CrossPasteIcon

        public init(kind: ContentTypeKind, localizationKey: String, icon: CrossPasteIcon) {
            self.kind = kind
            self.localizationKey = localizationKey
            self.icon = icon
        }
    }

    /// Exact order and icons from Kotlin `NetworkSettingsContentView.kt` + `PasteTypeExt.kt`.
    public static let contentTypeItems: [ContentTypeItem] = [
        ContentTypeItem(kind: .text, localizationKey: "sync_text", icon: .title),
        ContentTypeItem(kind: .url, localizationKey: "sync_url", icon: .link),
        ContentTypeItem(kind: .html, localizationKey: "sync_html", icon: .code),
        ContentTypeItem(kind: .rtf, localizationKey: "sync_rtf", icon: .article),
        ContentTypeItem(kind: .image, localizationKey: "sync_image", icon: .image),
        ContentTypeItem(kind: .file, localizationKey: "sync_file", icon: .docs),
        ContentTypeItem(kind: .color, localizationKey: "sync_color", icon: .palette),
    ]

    public static func isEnabled(_ kind: ContentTypeKind, in snapshot: SettingsSnapshot) -> Bool {
        switch kind {
        case .text: return snapshot.enableSyncText
        case .url: return snapshot.enableSyncUrl
        case .html: return snapshot.enableSyncHtml
        case .rtf: return snapshot.enableSyncRtf
        case .image: return snapshot.enableSyncImage
        case .file: return snapshot.enableSyncFile
        case .color: return snapshot.enableSyncColor
        }
    }

    public static func patch(for kind: ContentTypeKind, enabled: Bool) -> SettingsPatch {
        switch kind {
        case .text: return SettingsPatch(enableSyncText: enabled)
        case .url: return SettingsPatch(enableSyncUrl: enabled)
        case .html: return SettingsPatch(enableSyncHtml: enabled)
        case .rtf: return SettingsPatch(enableSyncRtf: enabled)
        case .image: return SettingsPatch(enableSyncImage: enabled)
        case .file: return SettingsPatch(enableSyncFile: enabled)
        case .color: return SettingsPatch(enableSyncColor: enabled)
        }
    }

    public static func iconColor(
        for kind: ContentTypeKind,
        in typeIcons: PasteTypeIconColorSet
    ) -> IconColorPair {
        switch kind {
        case .text: return typeIcons.text
        case .url: return typeIcons.url
        case .html: return typeIcons.html
        case .rtf: return typeIcons.rtf
        case .image: return typeIcons.image
        case .file: return typeIcons.file
        case .color: return typeIcons.color
        }
    }
}

struct NetworkSettingsView: View {
    @ObservedObject var localeStore: LocaleStore
    @ObservedObject var settingsStore: SettingsStore
    @ObservedObject var devicesStore: DevicesStore

    @Environment(\.crossPasteTheme) private var theme

    var body: some View {
        let s = settingsStore.snapshot
        let portText = SyncSettingsSpec.formatPort(s.port, unknownLabel: localeStore.t("unknown"))
        let typeIcons = theme.palette.pasteTypeIcons

        MainWindowScrollView {
            VStack(spacing: CrossPasteUISize.tiny) {
                SettingSectionHeader(title: localeStore.t("local_devices"))

                SettingSectionCard {
                    SettingSwitchRow(
                        title: localeStore.t("allow_discovery_by_new_devices"),
                        icon: .visibility,
                        iconColor: theme.iconColors.blue,
                        isSmall: true,
                        isOn: s.enableDiscovery
                    ) { v in
                        settingsStore.setDiscoveryEnabled(v)
                    }
                    SettingRowDivider()

                    if settingsStore.isLoadingNetworkInterfaces {
                        HStack {
                            ProgressView()
                                .controlSize(.small)
                            Spacer()
                        }
                        .padding(.horizontal, CrossPasteUISize.medium)
                        .frame(minHeight: CrossPasteUISize.smallSettingRowMinHeight)
                    } else if settingsStore.networkInterfaces.isEmpty {
                        HStack {
                            Text(localeStore.t("no_network_interface_available"))
                                .font(theme.font(size: 14, weight: .regular))
                                .foregroundStyle(theme.onSurface)
                            Spacer()
                        }
                        .padding(.horizontal, CrossPasteUISize.medium)
                        .frame(minHeight: CrossPasteUISize.smallSettingRowMinHeight)
                    } else {
                        ForEach(
                            Array(settingsStore.networkInterfaces.enumerated()),
                            id: \.offset
                        ) { _, info in
                            let isChecked = s.useNetworkInterfaces.contains(info.name)
                            NetworkInterfaceCheckboxRow(
                                info: info,
                                virtualLabel: localeStore.t("virtual"),
                                isChecked: isChecked
                            ) { nextChecked in
                                settingsStore.toggleNetworkInterface(
                                    info.name,
                                    isChecked: nextChecked
                                )
                            }
                        }
                    }

                    SettingRowDivider()
                    HStack(spacing: CrossPasteUISize.medium) {
                        SettingIconBadge(
                            icon: .power,
                            iconColor: theme.iconColors.purple,
                            isSmall: true
                        )
                        Text(localeStore.t("port"))
                            .font(theme.font(size: 14, weight: .regular))
                            .foregroundStyle(theme.onSurface)
                        Spacer(minLength: CrossPasteUISize.tiny)
                        Text(portText)
                            .font(theme.font(size: 14, weight: .regular).monospacedDigit())
                            .foregroundStyle(theme.onSurfaceVariant)
                    }
                    .padding(.horizontal, CrossPasteUISize.medium)
                    .padding(.vertical, 8)
                    .frame(minHeight: CrossPasteUISize.smallSettingRowMinHeight)
                }

                SettingSectionHeader(
                    title: localeStore.t("sync_settings"),
                    topPadding: CrossPasteUISize.medium
                )

                SettingSectionCard {
                    SettingSwitchRow(
                        title: localeStore.t("encrypted_sync"),
                        icon: .shield,
                        iconColor: theme.iconColors.green,
                        isSmall: true,
                        isOn: s.enableEncryptSync
                    ) { v in
                        settingsStore.update(SettingsPatch(enableEncryptSync: v))
                    }
                    SettingRowDivider()
                    SettingSwitchRow(
                        title: localeStore.t("sync_file_size_limit"),
                        icon: .syncAlt,
                        iconColor: theme.iconColors.indigo,
                        isSmall: true,
                        isOn: s.enabledSyncFileSizeLimit
                    ) { v in
                        withAnimation(.easeInOut(duration: 0.2)) {
                            _ = settingsStore.update(SettingsPatch(enabledSyncFileSizeLimit: v))
                        }
                    }
                    if s.enabledSyncFileSizeLimit {
                        VStack(spacing: 0) {
                            SettingRowDivider()
                            SettingCounterRow(
                                title: localeStore.t("max_sync_file_size"),
                                icon: .docs,
                                iconColor: theme.iconColors.red,
                                isSmall: true,
                                value: s.maxSyncFileSizeMib,
                                minimum: SyncSettingsSpec.minSyncFileSizeMib,
                                step: 1,
                                unit: "MB"
                            ) { v in
                                settingsStore.update(SettingsPatch(maxSyncFileSizeMib: v))
                            }
                        }
                        .transition(.opacity.combined(with: .move(edge: .top)))
                    }
                    SettingRowDivider()
                    SettingSwitchRow(
                        title: localeStore.t("auto_pull_missed_pastes"),
                        icon: .sync,
                        iconColor: theme.iconColors.blue,
                        isSmall: true,
                        isOn: s.enableAutoPastePull
                    ) { v in
                        withAnimation(.easeInOut(duration: 0.2)) {
                            _ = settingsStore.update(SettingsPatch(enableAutoPastePull: v))
                        }
                    }
                    if s.enableAutoPastePull {
                        VStack(spacing: 0) {
                            SettingRowDivider()
                            SettingSwitchRow(
                                title: localeStore.t("auto_pull_write_clipboard"),
                                icon: .contentPaste,
                                iconColor: theme.iconColors.purple,
                                isSmall: true,
                                isOn: s.enableAutoPullWriteClipboard
                            ) { v in
                                settingsStore.update(SettingsPatch(enableAutoPullWriteClipboard: v))
                            }
                        }
                        .transition(.opacity.combined(with: .move(edge: .top)))
                    }
                    SettingRowDivider()
                    SettingSwitchRow(
                        title: localeStore.t("enable_clipboard_relay"),
                        icon: .share,
                        iconColor: theme.iconColors.yellow,
                        isSmall: true,
                        isOn: s.enableClipboardRelay
                    ) { v in
                        settingsStore.update(SettingsPatch(enableClipboardRelay: v))
                    }
                }
                .animation(.easeInOut(duration: 0.2), value: s.enabledSyncFileSizeLimit)
                .animation(.easeInOut(duration: 0.2), value: s.enableAutoPastePull)

                SettingSectionHeader(
                    title: localeStore.t("sync_content_types"),
                    topPadding: CrossPasteUISize.medium
                )

                SettingSectionCard {
                    ForEach(Array(SyncSettingsSpec.contentTypeItems.enumerated()), id: \.offset) { index, item in
                        if index > 0 {
                            SettingRowDivider()
                        }
                        SettingSwitchRow(
                            title: localeStore.t(item.localizationKey),
                            icon: item.icon,
                            iconColor: SyncSettingsSpec.iconColor(for: item.kind, in: typeIcons),
                            isSmall: true,
                            isOn: SyncSettingsSpec.isEnabled(item.kind, in: s)
                        ) { v in
                            settingsStore.update(SyncSettingsSpec.patch(for: item.kind, enabled: v))
                        }
                    }
                }

                SettingSectionHeader(
                    title: localeStore.t("blacklist"),
                    topPadding: CrossPasteUISize.medium
                )

                if devicesStore.snapshot.blockedDevices.isEmpty {
                    SettingSectionCard {
                        HStack {
                            Text(localeStore.t("no_blocked_devices"))
                                .font(theme.font(size: 14, weight: .regular))
                                .foregroundStyle(theme.onSurface)
                            Spacer()
                        }
                        .padding(.horizontal, CrossPasteUISize.medium)
                        .frame(minHeight: CrossPasteUISize.smallSettingRowMinHeight)
                    }
                } else {
                    VStack(spacing: CrossPasteUISize.tiny) {
                        ForEach(devicesStore.snapshot.blockedDevices, id: \.appInstanceId) { blocked in
                            BlockedDeviceRowCard(
                                localeStore: localeStore,
                                device: blocked
                            ) {
                                devicesStore.unblockDevice(appInstanceId: blocked.appInstanceId)
                            }
                        }
                    }
                }
            }
            .padding(.horizontal, CrossPasteUISize.medium)
            .padding(.bottom, CrossPasteUISize.medium)
        }
    }
}

/// 1:1 compact checkbox matching Kotlin `SettingCheckboxView.kt` (`CompactCheckbox`: `16×16`, radius `4`).
private struct CompactCheckboxView: View {
    let isChecked: Bool

    @Environment(\.crossPasteTheme) private var theme

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: CrossPasteUISize.tiny3X, style: .continuous)
        ZStack {
            if isChecked {
                shape
                    .fill(theme.primary)
                CrossPasteIconView(.check, size: CrossPasteUISize.small2X)
                    .foregroundStyle(theme.onPrimary)
            } else {
                shape
                    .stroke(theme.outline, lineWidth: CrossPasteUISize.tiny5X)
            }
        }
        .frame(width: CrossPasteUISize.medium, height: CrossPasteUISize.medium)
    }
}

/// Custom `ToggleStyle` that renders Kotlin's `16×16` `CompactCheckbox` inside a native SwiftUI
/// `Toggle` so Tab keyboard navigation, Space activation, and checkbox accessibility semantics stay intact.
private struct CompactCheckboxRowToggleStyle: ToggleStyle {
    let isHovered: Bool

    @Environment(\.crossPasteTheme) private var theme

    func makeBody(configuration: Configuration) -> some View {
        Button {
            configuration.isOn.toggle()
        } label: {
            HStack(spacing: CrossPasteUISize.small2X) {
                CompactCheckboxView(isChecked: configuration.isOn)
                configuration.label
            }
            .padding(.horizontal, CrossPasteUISize.medium)
            .frame(
                maxWidth: .infinity,
                minHeight: CrossPasteUISize.smallSettingRowMinHeight,
                alignment: .leading
            )
            .background(isHovered ? theme.onSurface.opacity(0.04) : Color.clear)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(.isToggle)
    }
}

private struct NetworkInterfaceCheckboxRow: View {
    let info: NetworkInterfaceViewModel
    let virtualLabel: String
    let isChecked: Bool
    let onChange: (Bool) -> Void

    @Environment(\.crossPasteTheme) private var theme
    @State private var isHovered = false

    var body: some View {
        Toggle(
            isOn: Binding(
                get: { isChecked },
                set: { onChange($0) }
            )
        ) {
            HStack(spacing: CrossPasteUISize.tiny) {
                HStack(spacing: CrossPasteUISize.small2X) {
                    Text(info.name)
                        .font(theme.font(size: 14, weight: .regular))
                        .foregroundStyle(theme.onSurface)
                        .lineLimit(1)

                    if info.isLikelyVirtual {
                        Text(virtualLabel)
                            .font(theme.font(size: 11, weight: .semibold))
                            .foregroundStyle(theme.onSecondaryContainer)
                            .padding(.horizontal, CrossPasteUISize.tiny)
                            .padding(.vertical, CrossPasteUISize.tiny4X)
                            .background(
                                RoundedRectangle(cornerRadius: CrossPasteUISize.medium, style: .continuous)
                                    .fill(theme.secondaryContainer)
                            )
                            .overlay(
                                RoundedRectangle(cornerRadius: CrossPasteUISize.medium, style: .continuous)
                                    .stroke(theme.outlineVariant, lineWidth: CrossPasteUISize.tiny5X)
                            )
                    }
                }

                Spacer(minLength: CrossPasteUISize.tiny)

                Text("\(info.hostAddress)/\(info.networkPrefixLength)")
                    .font(theme.font(size: 14, weight: .regular).monospacedDigit())
                    .foregroundStyle(theme.onSurfaceVariant)
                    .lineLimit(1)
            }
        }
        .toggleStyle(CompactCheckboxRowToggleStyle(isHovered: isHovered))
        .onHover { isHovered = $0 }
    }
}

// MARK: - About (`AboutContentView.kt`)

struct AboutSettingsView: View {
    @ObservedObject var localeStore: LocaleStore
    @ObservedObject var settingsStore: SettingsStore
    @ObservedObject var router: MainWindowRouter

    @Environment(\.crossPasteTheme) private var theme

    var body: some View {
        MainWindowScrollView {
            VStack(spacing: 0) {
                // Brand Section
                VStack(spacing: 0) {
                    AnimatedCrossPasteLogoView(size: 64) {
                        settingsStore.update(
                            SettingsPatch(enableDebugMode: !settingsStore.snapshot.enableDebugMode)
                        )
                    }

                    Text(settingsStore.snapshot.enableDebugMode ? "CrossPaste [Debug]" : "CrossPaste")
                        .font(theme.font(size: 22, weight: .bold))
                        .foregroundStyle(theme.onSurface)
                        .padding(.top, 10)

                    Text("Version \(settingsStore.snapshot.appVersion)")
                        .font(theme.font(size: 12))
                        .foregroundStyle(theme.onSurfaceVariant)
                        .padding(.top, 3)

                    HStack(spacing: 14) {
                        AboutSocialButton(
                            icon: .brandGithub,
                            iconSize: 19,
                            label: "GitHub",
                            identifier: "AboutSocialButton-github"
                        ) {
                            openURL("https://github.com/CrossPaste")
                        }
                        AboutSocialButton(
                            icon: .brandX,
                            iconSize: 15,
                            label: "X",
                            identifier: "AboutSocialButton-x"
                        ) {
                            openURL("https://x.com/CrossPaste")
                        }
                        AboutSocialButton(
                            icon: .language,
                            iconSize: 19,
                            label: localeStore.t("official_website"),
                            identifier: "AboutSocialButton-website"
                        ) {
                            openURL("https://crosspaste.com")
                        }
                    }
                    .padding(.top, 14)
                }
                .padding(.top, 8)
                .padding(.bottom, 16)

                // Resources Section
                SettingSectionHeader(title: localeStore.t("resources"))
                SettingSectionCard {
                    SettingNavRow(
                        title: localeStore.t("official_website"),
                        subtitle: localeStore.t("official_website_desc"),
                        icon: .language,
                        iconColor: theme.iconColors.blue
                    ) {
                        openURL("https://crosspaste.com")
                    }
                    SettingRowDivider()
                    SettingNavRow(
                        title: localeStore.t("getting_started"),
                        subtitle: localeStore.t("getting_started_desc"),
                        icon: .school,
                        iconColor: theme.iconColors.green
                    ) {
                        if let url = CrossPasteWebURLBuilder.tutorialURL(localeCode: localeStore.snapshot.locale) {
                            openURL(url.absoluteString)
                        }
                    }
                    SettingRowDivider()
                    SettingNavRow(
                        title: localeStore.t("change_log"),
                        subtitle: localeStore.t("change_log_desc"),
                        icon: .autoAwesome,
                        iconColor: theme.iconColors.purple
                    ) {
                        router.navigateAndClearStack(to: .changeLog)
                    }
                }

                // Support Section
                SettingSectionHeader(
                    title: localeStore.t("support"),
                    topPadding: CrossPasteUISize.medium
                )
                SettingSectionCard {
                    SettingNavRow(
                        title: localeStore.t("feedback"),
                        subtitle: localeStore.t("feedback_desc"),
                        icon: .feedback,
                        iconColor: theme.iconColors.amber
                    ) {
                        openURL("https://github.com/CrossPaste/crosspaste-desktop/issues")
                    }
                    SettingRowDivider()
                    SettingNavRow(
                        title: localeStore.t("contact_us"),
                        subtitle: localeStore.t("contact_us_desc"),
                        icon: .mail,
                        iconColor: theme.iconColors.cyan
                    ) {
                        openURL("mailto:support@crosspaste.com")
                    }
                }

                // Footer
                VStack(spacing: 5) {
                    HStack(spacing: 5) {
                        Text("Made with")
                            .font(theme.font(size: 11))
                            .foregroundStyle(theme.onSurfaceVariant)
                        CrossPasteIconView(.favorite, size: 12)
                            .foregroundStyle(theme.error)
                        Text("by CrossPaste Team")
                            .font(theme.font(size: 11))
                            .foregroundStyle(theme.onSurfaceVariant)
                    }
                    Text("© 2024 Compile Future")
                        .font(theme.font(size: 11))
                        .foregroundStyle(theme.onSurfaceVariant)
                }
                .padding(.top, 14)
                .padding(.bottom, 14)
            }
            .padding(.horizontal, CrossPasteUISize.medium)
        }
    }

    private func openURL(_ raw: String) {
        if let url = URL(string: raw) {
            NSWorkspace.shared.open(url)
        }
    }
}

private struct AboutSocialButton: View {
    let icon: CrossPasteIcon
    let iconSize: CGFloat
    let label: String
    let identifier: String
    let action: () -> Void

    @Environment(\.crossPasteTheme) private var theme
    @State private var isHovered = false

    var body: some View {
        Button(action: action) {
            CrossPasteIconView(icon, size: iconSize)
                .foregroundStyle(isHovered ? theme.primary : theme.onSurfaceVariant)
                .frame(width: 38, height: 38)
                .background(
                    Circle()
                        .fill(isHovered ? theme.primaryContainer : theme.sectionCardBackground)
                )
                .overlay(
                    Circle()
                        .stroke(
                            isHovered ? theme.primary.opacity(0.35) : theme.sectionCardBorder,
                            lineWidth: 1
                        )
                )
                .shadow(
                    color: theme.isDark ? Color.clear : Color.black.opacity(isHovered ? 0.08 : 0.04),
                    radius: isHovered ? 3 : 1.5,
                    x: 0,
                    y: 1
                )
                .contentShape(Circle())
        }
        .buttonStyle(AboutSocialButtonStyle())
        .help(label)
        .accessibilityLabel(label)
        .accessibilityIdentifier(identifier)
        .onHover { hovering in
            withAnimation(.easeInOut(duration: 0.15)) {
                isHovered = hovering
            }
        }
    }
}

private struct AboutSocialButtonStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .scaleEffect(configuration.isPressed ? 0.94 : 1.0)
            .animation(.easeOut(duration: 0.1), value: configuration.isPressed)
    }
}

// MARK: - Placeholder Views

struct PlaceholderRouteView: View {
    let icon: CrossPasteIcon
    let title: String
    let subtitle: String

    @Environment(\.crossPasteTheme) private var theme

    var body: some View {
        VStack(spacing: 12) {
            CrossPasteIconView(icon, size: 36)
                .foregroundStyle(theme.onSurfaceVariant)
            Text(title)
                .font(theme.font(size: 16, weight: .semibold))
                .foregroundStyle(theme.onSurface)
            Text(subtitle)
                .font(theme.font(size: 13))
                .foregroundStyle(theme.onSurfaceVariant)
                .multilineTextAlignment(.center)
                .frame(maxWidth: 300)
        }
        .padding(24)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}
