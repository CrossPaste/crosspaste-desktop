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
    @ObservedObject var router: MainWindowRouter

    @Environment(\.crossPasteTheme) private var theme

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
                }
            }
            .padding(.horizontal, CrossPasteUISize.medium)
            .padding(.bottom, CrossPasteUISize.medium)
        }
    }
}

