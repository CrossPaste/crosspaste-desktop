import AppKit
import ApplicationServices
import CrossPasteFFI
import SwiftUI

// MARK: - Keycap Pill (`KeyboardView.kt` 1:1 parity)

/// Renders a single keyboard keycap matching Kotlin `KeyboardView.kt`:
/// `surfaceContainerHighest` fill, `1 pt` `outlineVariant` border, `8 pt` corner radius,
/// `10 pt` horizontal / `6 pt` vertical padding, `14 pt` bold monospaced text.
public struct ShortcutKeyCapView: View {
    public let label: String
    public var isError: Bool

    @Environment(\.crossPasteTheme) private var theme

    public init(label: String, isError: Bool = false) {
        self.label = label
        self.isError = isError
    }

    public var body: some View {
        let shape = RoundedRectangle(cornerRadius: CrossPasteUISize.tiny, style: .continuous)
        Text(label)
            .font(.system(size: 14, weight: .bold, design: .monospaced))
            .foregroundStyle(isError ? theme.error : theme.onSurface)
            .padding(.horizontal, CrossPasteUISize.small3X)
            .padding(.vertical, CrossPasteUISize.tiny2X)
            .background(theme.surfaceContainerHighest)
            .clipShape(shape)
            .overlay(
                shape.stroke(
                    isError ? theme.error : theme.outlineVariant,
                    lineWidth: CrossPasteUISize.tiny5X
                )
            )
    }
}

/// Renders an ordered list of keycaps separated by `8 pt` spacing (`ShortcutKeyItemView`).
public struct ShortcutKeyCapsView: View {
    public let keys: [ShortcutKeyViewModel]
    public var isError: Bool

    public init(keys: [ShortcutKeyViewModel], isError: Bool = false) {
        self.keys = keys
        self.isError = isError
    }

    public var body: some View {
        HStack(spacing: CrossPasteUISize.tiny) {
            ForEach(Array(keys.enumerated()), id: \.offset) { _, key in
                ShortcutKeyCapView(label: key.label, isError: isError)
            }
        }
    }
}

// MARK: - Shortcuts Page (`ShortcutKeysContentView.kt` 1:1 parity)

public struct ShortcutKeysView: View {
    @ObservedObject public var localeStore: LocaleStore
    @ObservedObject public var shortcutsStore: ShortcutsStore

    @Environment(\.crossPasteTheme) private var theme
    private let permissionChecker: AccessibilityPermissionChecking
    @State private var trustScope: AccessibilityTrustScope

    public init(
        localeStore: LocaleStore,
        shortcutsStore: ShortcutsStore,
        permissionChecker: AccessibilityPermissionChecking = SystemAccessibilityChecker()
    ) {
        self.localeStore = localeStore
        self.shortcutsStore = shortcutsStore
        self.permissionChecker = permissionChecker
        self._trustScope = State(initialValue: permissionChecker.accessibilityTrustScope())
    }

    public var body: some View {
        MainWindowScrollView {
            VStack(spacing: CrossPasteUISize.tiny) {
                if trustScope != .allApplications {
                    autoPastePermissionBanner
                }

                SettingSectionHeader(title: localeStore.t("paste_action"))
                SettingSectionCard {
                    ForEach(Array(ShortcutAction.pasteActions.enumerated()), id: \.element) { index, action in
                        if index > 0 {
                            SettingRowDivider(leadingInset: CrossPasteUISize.medium)
                        }
                        let keys = shortcutsStore.keys(for: action)
                        ShortcutKeyRowView(
                            localeStore: localeStore,
                            action: action,
                            keys: keys,
                            isError: !keys.isEmpty && shortcutsStore.isRegistrationFailed(action)
                        ) {
                            shortcutsStore.beginEditing(action)
                        }
                    }
                }

                SettingSectionHeader(
                    title: localeStore.t("toggle_window"),
                    topPadding: CrossPasteUISize.medium
                )
                SettingSectionCard {
                    ForEach(Array(ShortcutAction.toggleWindowActions.enumerated()), id: \.element) { index, action in
                        if index > 0 {
                            SettingRowDivider(leadingInset: CrossPasteUISize.medium)
                        }
                        let keys = shortcutsStore.keys(for: action)
                        ShortcutKeyRowView(
                            localeStore: localeStore,
                            action: action,
                            keys: keys,
                            isError: !keys.isEmpty && shortcutsStore.isRegistrationFailed(action)
                        ) {
                            shortcutsStore.beginEditing(action)
                        }
                    }
                }

                SettingSectionHeader(
                    title: localeStore.t("quick_action"),
                    topPadding: CrossPasteUISize.medium
                )
                SettingSectionCard {
                    ForEach(Array(ShortcutAction.quickActions.enumerated()), id: \.element) { index, action in
                        if index > 0 {
                            SettingRowDivider(leadingInset: CrossPasteUISize.medium)
                        }
                        let keys = shortcutsStore.keys(for: action)
                        ShortcutKeyRowView(
                            localeStore: localeStore,
                            action: action,
                            keys: keys,
                            isError: !keys.isEmpty && shortcutsStore.isRegistrationFailed(action)
                        ) {
                            shortcutsStore.beginEditing(action)
                        }
                    }
                }
            }
            .padding(.horizontal, CrossPasteUISize.medium)
            .padding(.bottom, CrossPasteUISize.medium)
        }
        .onAppear {
            trustScope = permissionChecker.accessibilityTrustScope()
        }
        .onChange(of: shortcutsStore.showGrantAccessibilityDialog) { _, isShowing in
            if !isShowing {
                trustScope = permissionChecker.accessibilityTrustScope()
            }
        }
        .onReceive(NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)) { _ in
            trustScope = permissionChecker.accessibilityTrustScope()
        }
    }

    private var autoPastePermissionBanner: some View {
        let isPartial = trustScope == .selectedApplications
        let titleKey = isPartial
            ? "auto_paste_permission_partial_title"
            : "accessibility_permission_title"
        let descKey = isPartial
            ? "auto_paste_permission_partial_desc"
            : "auto_paste_permission_banner_desc"
        let buttonKey = isPartial
            ? "auto_paste_permission_manage_btn"
            : "auto_paste_permission_setup_btn"

        return HStack(spacing: 10) {
            CrossPasteIconView(.approval, size: 20)
                .foregroundStyle(theme.infoColor)
            VStack(alignment: .leading, spacing: 2) {
                Text(localeStore.t(titleKey))
                    .font(theme.font(size: 13, weight: .semibold))
                    .foregroundStyle(theme.infoOnContainer)
                Text(
                    localeStore.t(
                        descKey,
                        ["shortcut": shortcutsStore.pasteShortcutDisplayString]
                    )
                )
                .font(theme.font(size: 11.5))
                .foregroundStyle(theme.infoOnContainer.opacity(0.85))
                .fixedSize(horizontal: false, vertical: true)
            }
            Spacer(minLength: 8)
            Button(localeStore.t(buttonKey)) {
                shortcutsStore.showGrantAccessibilityDialog = true
            }
            .controlSize(.small)
        }
        .padding(12)
        .background(
            RoundedRectangle(
                cornerRadius: CrossPasteUISize.small2X,
                style: .continuous
            )
            .fill(theme.infoContainer)
        )
    }
}

private struct ShortcutKeyRowView: View {
    @ObservedObject var localeStore: LocaleStore
    let action: ShortcutAction
    let keys: [ShortcutKeyViewModel]
    let isError: Bool
    let onTap: () -> Void

    @Environment(\.crossPasteTheme) private var theme
    @State private var isHovered = false

    var body: some View {
        Button(action: onTap) {
            HStack(spacing: CrossPasteUISize.medium) {
                Text(localeStore.t(action.localizationKey))
                    .font(theme.font(size: 14, weight: .regular))
                    .foregroundStyle(theme.onSurface)
                    .lineLimit(1)
                Spacer(minLength: CrossPasteUISize.tiny)
                if keys.isEmpty {
                    Text(localeStore.t("unassigned"))
                        .font(theme.font(size: 12, weight: .medium))
                        .foregroundStyle(theme.onSurfaceVariant)
                } else {
                    ShortcutKeyCapsView(keys: keys, isError: isError)
                }
            }
            .padding(.horizontal, CrossPasteUISize.medium)
            .padding(.vertical, 10)
            .frame(minHeight: CrossPasteUISize.settingRowMinHeight)
            .background(isHovered ? theme.onSurface.opacity(0.04) : Color.clear)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .onHover { isHovered = $0 }
    }
}

// MARK: - Shortcuts Modal Overlay (`SetShortcutKeysDialog.kt` & `GrantAccessibilityDialog.kt`)

public struct ShortcutsModalOverlay: View {
    @ObservedObject public var localeStore: LocaleStore
    @ObservedObject public var shortcutsStore: ShortcutsStore
    @ObservedObject public var notificationStore: NotificationStore

    @Environment(\.crossPasteTheme) private var theme

    public init(
        localeStore: LocaleStore,
        shortcutsStore: ShortcutsStore,
        notificationStore: NotificationStore
    ) {
        self.localeStore = localeStore
        self.shortcutsStore = shortcutsStore
        self.notificationStore = notificationStore
    }

    public var body: some View {
        if let action = shortcutsStore.activeEditingAction {
            modalContainer(width: 380, dismissOnClickOutside: true) {
                shortcutsStore.endEditing()
            } content: {
                SetShortcutKeysDialogView(
                    localeStore: localeStore,
                    shortcutsStore: shortcutsStore,
                    notificationStore: notificationStore,
                    action: action
                ) {
                    shortcutsStore.endEditing()
                }
                .id(action)
            }
        } else if shortcutsStore.showGrantAccessibilityDialog {
            modalContainer(width: 380, dismissOnClickOutside: true) {
                shortcutsStore.showGrantAccessibilityDialog = false
            } content: {
                GrantAccessibilityDialogView(
                    localeStore: localeStore,
                    pasteShortcutDisplay: shortcutsStore.pasteShortcutDisplayString,
                    onGrantedConfirm: {
                        shortcutsStore.showGrantAccessibilityDialog = false
                    }
                ) {
                    shortcutsStore.showGrantAccessibilityDialog = false
                }
            }
        }
    }

    private func modalContainer<Content: View>(
        width: CGFloat = 360,
        dismissOnClickOutside: Bool,
        onDismiss: @escaping () -> Void,
        @ViewBuilder content: () -> Content
    ) -> some View {
        ZStack {
            Color.black.opacity(theme.isDark ? 0.56 : 0.34)
                .ignoresSafeArea()
                .contentShape(Rectangle())
                .onTapGesture {
                    if dismissOnClickOutside {
                        onDismiss()
                    }
                }

            content()
                .frame(width: width)
                .background(
                    RoundedRectangle(cornerRadius: 24, style: .continuous)
                        .fill(theme.surfaceContainerHigh)
                )
                .overlay(
                    RoundedRectangle(cornerRadius: 24, style: .continuous)
                        .stroke(theme.outlineVariant, lineWidth: 1)
                )
                .shadow(
                    color: Color.black.opacity(theme.isDark ? 0.45 : 0.18),
                    radius: 24,
                    x: 0,
                    y: 10
                )
        }
        .transition(.opacity)
    }
}

/// macOS shortcut editor dialog based on Kotlin `SetShortcutKeysDialog.kt` (`width = 380`),
/// extended with an explicit leading `Clear` button for assigned shortcuts (issue #5490).
public struct SetShortcutKeysDialogView: View {
    @ObservedObject public var localeStore: LocaleStore
    @ObservedObject public var shortcutsStore: ShortcutsStore
    @ObservedObject public var notificationStore: NotificationStore
    public let action: ShortcutAction
    public let onDismiss: () -> Void

    @Environment(\.crossPasteTheme) private var theme
    @State private var capturedKeys: [ShortcutKeyViewModel] = []
    @State private var keyDownMonitor: Any?
    @State private var flagsMonitor: Any?
    @State private var lastModifierFlags: NSEvent.ModifierFlags = []

    public init(
        localeStore: LocaleStore,
        shortcutsStore: ShortcutsStore,
        notificationStore: NotificationStore,
        action: ShortcutAction,
        onDismiss: @escaping () -> Void
    ) {
        self.localeStore = localeStore
        self.shortcutsStore = shortcutsStore
        self.notificationStore = notificationStore
        self.action = action
        self.onDismiss = onDismiss
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            // Title row (`Keyboard` icon 24 pt + 16 pt spacing + `shortcut_setting_title`)
            HStack(spacing: CrossPasteUISize.medium) {
                CrossPasteIconView(.keyboard, size: CrossPasteUISize.xLarge)
                    .foregroundStyle(theme.primary)
                Text(localeStore.t("shortcut_setting_title"))
                    .font(theme.font(size: 20, weight: .semibold))
                    .foregroundStyle(theme.onSurface)
                    .lineLimit(1)
                Spacer(minLength: 0)
            }
            .padding(.top, CrossPasteUISize.tiny)

            // Body (`shortcut_setting_desc` + 24 pt gap + 48 pt bordered capture box)
            VStack(alignment: .leading, spacing: CrossPasteUISize.xLarge) {
                Text(localeStore.t("shortcut_setting_desc"))
                    .font(theme.font(size: 13.5, weight: .regular))
                    .foregroundStyle(theme.onSurfaceVariant)
                    .lineSpacing(3)
                    .fixedSize(horizontal: false, vertical: true)

                let boxShape = RoundedRectangle(cornerRadius: CrossPasteUISize.tiny, style: .continuous)
                HStack(spacing: CrossPasteUISize.tiny) {
                    CrossPasteIconView(.edit, size: CrossPasteUISize.medium)
                        .foregroundStyle(theme.primary)
                    Spacer(minLength: CrossPasteUISize.tiny)
                    if capturedKeys.isEmpty {
                        Text(localeStore.t("press_shortcut_keys"))
                            .font(theme.font(size: 12.5, weight: .regular))
                            .foregroundStyle(theme.onSurfaceVariant)
                    } else {
                        ShortcutKeyCapsView(keys: capturedKeys)
                    }
                }
                .padding(.horizontal, CrossPasteUISize.medium)
                .frame(maxWidth: .infinity)
                .frame(height: 44)
                .background(theme.surfaceContainer)
                .clipShape(boxShape)
                .overlay(
                    boxShape.stroke(theme.primary, lineWidth: 1.5)
                )
            }
            .padding(.top, CrossPasteUISize.medium)
            .padding(.bottom, CrossPasteUISize.xLarge)

            // Actions (leading `Clear` when assigned + trailing `Cancel` and `Confirm`)
            HStack(spacing: CrossPasteUISize.tiny) {
                if canClear {
                    CrossPasteDialogButton(
                        title: localeStore.t("shortcut_clear"),
                        type: .errorText
                    ) {
                        clearSelection()
                    }
                }
                Spacer(minLength: 0)
                CrossPasteDialogButton(
                    title: localeStore.t("cancel"),
                    type: .text
                ) {
                    onDismiss()
                }
                CrossPasteDialogButton(
                    title: localeStore.t("confirm"),
                    type: .tonal,
                    isEnabled: canConfirm
                ) {
                    confirmSelection()
                }
            }
        }
        .padding(CrossPasteUISize.xLarge)
        .onAppear {
            installMonitors()
        }
        .onDisappear {
            removeMonitors()
        }
    }

    public static func canClear(
        action: ShortcutAction,
        existingKeys: [ShortcutKeyViewModel]
    ) -> Bool {
        action != .paste && !existingKeys.isEmpty
    }

    public static func canConfirm(capturedKeys: [ShortcutKeyViewModel]) -> Bool {
        !capturedKeys.isEmpty
    }

    private var canClear: Bool {
        Self.canClear(action: action, existingKeys: shortcutsStore.keys(for: action))
    }

    private var canConfirm: Bool {
        Self.canConfirm(capturedKeys: capturedKeys)
    }

    /// Validates `capturedKeys` against macOS runtime dispatch rules and persists via
    /// `shortcutsStore`, returning `true` only when the dialog should dismiss.
    @MainActor
    public static func submitCapturedKeys(
        action: ShortcutAction,
        capturedKeys: [ShortcutKeyViewModel],
        localeStore: LocaleStore,
        shortcutsStore: ShortcutsStore,
        notificationStore: NotificationStore
    ) -> Bool {
        guard MacShortcutKeyMapper.isSupportedBinding(action: action, keys: capturedKeys) else {
            notificationStore.pushLocal(
                title: localeStore.t("shortcut_invalid_combination"),
                messageType: .error
            )
            return false
        }

        let codes = capturedKeys.map(\.code)
        guard let result = shortcutsStore.updateShortcut(action: action, keyCodes: codes) else {
            if let message = shortcutsStore.lastErrorMessage {
                notificationStore.pushLocal(title: message, messageType: .error)
            }
            return false
        }

        switch result {
        case .updated:
            return true

        case .reservedForPaste:
            notificationStore.pushLocal(
                title: localeStore.t("shortcut_reserved_for_paste"),
                messageType: .error
            )
            return false

        case let .alreadyAssigned(conflictingAction):
            let conflictingTitle = localeStore.t(conflictingAction.localizationKey)
            notificationStore.pushLocal(
                title: localeStore.t("shortcut_already_assigned", ["action": conflictingTitle]),
                messageType: .error
            )
            return false
        }
    }

    private func confirmSelection() {
        guard canConfirm else { return }
        let saved = Self.submitCapturedKeys(
            action: action,
            capturedKeys: capturedKeys,
            localeStore: localeStore,
            shortcutsStore: shortcutsStore,
            notificationStore: notificationStore
        )
        if saved {
            capturedKeys = []
            onDismiss()
        }
    }

    private func clearSelection() {
        guard canClear else { return }
        let saved = Self.submitCapturedKeys(
            action: action,
            capturedKeys: [],
            localeStore: localeStore,
            shortcutsStore: shortcutsStore,
            notificationStore: notificationStore
        )
        if saved {
            capturedKeys = []
            onDismiss()
        }
    }

    private func installMonitors() {
        removeMonitors()
        lastModifierFlags = NSEvent.modifierFlags.intersection(MacShortcutKeyMapper.relevantModifiers)

        keyDownMonitor = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { event in
            let catalog = shortcutsStore.keyCatalog
            if let captured = MacShortcutKeyMapper.captureOnKeyDown(
                keyCode: event.keyCode,
                modifierFlags: event.modifierFlags,
                catalog: catalog
            ) {
                capturedKeys = captured
            }
            // Always swallow keyDown while capturing so Esc/Enter/Tab/Space record cleanly
            // instead of beeping or activating background buttons.
            return nil
        }

        flagsMonitor = NSEvent.addLocalMonitorForEvents(matching: .flagsChanged) { event in
            let catalog = shortcutsStore.keyCatalog
            let currentFlags = event.modifierFlags.intersection(MacShortcutKeyMapper.relevantModifiers)
            if let captured = MacShortcutKeyMapper.captureOnFlagsChanged(
                previousFlags: lastModifierFlags,
                currentFlags: currentFlags,
                catalog: catalog
            ) {
                capturedKeys = captured
            }
            lastModifierFlags = currentFlags
            return event
        }
    }

    private func removeMonitors() {
        if let keyDownMonitor {
            NSEvent.removeMonitor(keyDownMonitor)
            self.keyDownMonitor = nil
        }
        if let flagsMonitor {
            NSEvent.removeMonitor(flagsMonitor)
            self.flagsMonitor = nil
        }
    }
}

/// User-triggered macOS Auto-Paste permission guidance dialog (evolved from Kotlin
/// `GrantAccessibilityDialog.kt`, updated for Carbon zero-permission global hotkeys and macOS
/// 27 / 27.3 Privacy & Security pane naming).
public struct GrantAccessibilityDialogView: View {
    @ObservedObject public var localeStore: LocaleStore
    public let pasteShortcutDisplay: String
    public let onGrantedConfirm: (() -> Void)?
    public let onDismiss: () -> Void

    private let permissionChecker: AccessibilityPermissionChecking
    private let permissionPane: MacOSAutoPastePermissionPane

    @Environment(\.crossPasteTheme) private var theme
    @State private var initialTrustScope: AccessibilityTrustScope
    @State private var currentTrustScope: AccessibilityTrustScope

    public init(
        localeStore: LocaleStore,
        pasteShortcutDisplay: String = "⌘V",
        permissionChecker: AccessibilityPermissionChecking = SystemAccessibilityChecker(),
        permissionPane: MacOSAutoPastePermissionPane = .resolve(),
        onGrantedConfirm: (() -> Void)? = nil,
        onDismiss: @escaping () -> Void
    ) {
        self.localeStore = localeStore
        self.pasteShortcutDisplay = pasteShortcutDisplay
        self.permissionChecker = permissionChecker
        self.permissionPane = permissionPane
        self.onGrantedConfirm = onGrantedConfirm
        self.onDismiss = onDismiss
        let initial = permissionChecker.accessibilityTrustScope()
        self._initialTrustScope = State(initialValue: initial)
        self._currentTrustScope = State(initialValue: initial)
    }

    /// Returns `true` when the user newly elevated Auto-Paste permission while this dialog is open:
    /// - Opened from `.denied` -> elevated to `.selectedApplications` or `.allApplications`.
    /// - Opened from `.selectedApplications` -> elevated to `.allApplications`.
    /// When opened to manage existing permissions without elevating further, keeps "Open System
    /// Settings" available so the user can inspect or add apps.
    public static func hasNewlyElevatedTrust(
        initial: AccessibilityTrustScope,
        current: AccessibilityTrustScope
    ) -> Bool {
        switch initial {
        case .denied:
            return current != .denied
        case .selectedApplications:
            return current == .allApplications
        case .allApplications:
            return false
        }
    }

    private var hasNewlyElevatedTrust: Bool {
        Self.hasNewlyElevatedTrust(initial: initialTrustScope, current: currentTrustScope)
    }

    public var body: some View {
        let settingsPath = localeStore.t(permissionPane.settingsPathLocalizationKey)
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: CrossPasteUISize.medium) {
                CrossPasteIconView(.approval, size: CrossPasteUISize.xLarge)
                    .foregroundStyle(theme.primary)
                Text(localeStore.t("accessibility_permission_title"))
                    .font(theme.font(size: 20, weight: .semibold))
                    .foregroundStyle(theme.onSurface)
                Spacer(minLength: 0)
            }
            .padding(.top, CrossPasteUISize.tiny)

            VStack(alignment: .leading, spacing: CrossPasteUISize.small2X) {
                Text(
                    localeStore.t(
                        "accessibility_permission_desc",
                        [
                            "path": settingsPath,
                            "shortcut": pasteShortcutDisplay,
                        ]
                    )
                )
                .font(theme.font(size: 13.5, weight: .regular))
                .foregroundStyle(theme.onSurfaceVariant)
                .lineSpacing(3)
                .fixedSize(horizontal: false, vertical: true)

                if permissionPane.supportsPerAppSelection {
                    HStack(alignment: .top, spacing: CrossPasteUISize.tiny) {
                        CrossPasteIconView(.info, size: 15)
                            .foregroundStyle(theme.infoColor)
                            .padding(.top, 1)
                        Text(localeStore.t("auto_paste_permission_macos27_3_tip"))
                            .font(theme.font(size: 12, weight: .regular))
                            .foregroundStyle(theme.onSurfaceVariant)
                            .lineSpacing(2)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                    .padding(10)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(
                        RoundedRectangle(
                            cornerRadius: CrossPasteUISize.tiny,
                            style: .continuous
                        )
                        .fill(theme.surfaceContainer)
                    )
                }
            }
            .padding(.top, CrossPasteUISize.medium)
            .padding(.bottom, CrossPasteUISize.xLarge)

            HStack(spacing: CrossPasteUISize.tiny) {
                Spacer(minLength: 0)
                CrossPasteDialogButton(
                    title: localeStore.t("cancel"),
                    type: .text
                ) {
                    onDismiss()
                }
                if hasNewlyElevatedTrust {
                    CrossPasteDialogButton(
                        title: localeStore.t("confirm"),
                        type: .filled
                    ) {
                        if let onGrantedConfirm {
                            onGrantedConfirm()
                        } else {
                            onDismiss()
                        }
                    }
                } else {
                    CrossPasteDialogButton(
                        title: localeStore.t("accessibility_permission_btn"),
                        type: .filled
                    ) {
                        PasteActionController.openAccessibilitySettings()
                    }
                }
            }
        }
        .padding(CrossPasteUISize.xLarge)
        .onReceive(NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)) { _ in
            currentTrustScope = permissionChecker.accessibilityTrustScope()
        }
        .task {
            while !Task.isCancelled {
                let scope = permissionChecker.accessibilityTrustScope()
                currentTrustScope = scope
                if Self.hasNewlyElevatedTrust(initial: initialTrustScope, current: scope) {
                    break
                }
                try? await Task.sleep(nanoseconds: 2_000_000_000)
            }
        }
    }
}
