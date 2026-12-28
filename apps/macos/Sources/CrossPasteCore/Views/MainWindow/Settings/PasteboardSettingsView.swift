import AppKit
import CrossPasteFFI
import SwiftUI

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
    @ObservedObject var shortcutsStore: ShortcutsStore
    @ObservedObject var router: MainWindowRouter

    private let permissionChecker: AccessibilityPermissionChecking
    @State private var trustScope: AccessibilityTrustScope

    @Environment(\.crossPasteTheme) private var theme

    init(
        localeStore: LocaleStore,
        settingsStore: SettingsStore,
        shortcutsStore: ShortcutsStore,
        router: MainWindowRouter,
        permissionChecker: AccessibilityPermissionChecking = SystemAccessibilityChecker()
    ) {
        self.localeStore = localeStore
        self.settingsStore = settingsStore
        self.shortcutsStore = shortcutsStore
        self.router = router
        self.permissionChecker = permissionChecker
        self._trustScope = State(initialValue: permissionChecker.accessibilityTrustScope())
    }

    var body: some View {
        let s = settingsStore.snapshot
        let typeIcons = theme.palette.pasteTypeIcons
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
                    title: localeStore.t("record_content_types"),
                    topPadding: CrossPasteUISize.medium,
                    infoTooltip: localeStore.t("record_content_types_desc")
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
                            isOn: SyncSettingsSpec.isRecordEnabled(item.kind, in: s)
                        ) { v in
                            settingsStore.update(SyncSettingsSpec.recordPatch(for: item.kind, enabled: v))
                        }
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

                    SettingRowDivider()

                    SettingNavRow(
                        title: localeStore.t("auto_paste_permission_setting_title"),
                        subtitle: autoPastePermissionStatusText,
                        icon: .approval,
                        iconColor: trustScope == .allApplications
                            ? theme.iconColors.green
                            : theme.iconColors.blue
                    ) {
                        shortcutsStore.showGrantAccessibilityDialog = true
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

    private var autoPastePermissionStatusText: String {
        switch trustScope {
        case .allApplications:
            return localeStore.t("auto_paste_permission_status_all")
        case .selectedApplications:
            return localeStore.t("auto_paste_permission_status_selected")
        case .denied:
            return localeStore.t(
                "auto_paste_permission_status_denied",
                ["shortcut": shortcutsStore.pasteShortcutDisplayString]
            )
        }
    }
}

