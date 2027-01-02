import AppKit
import CrossPasteFFI
import SwiftUI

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
        .onAppear {
            settingsStore.refreshLaunchAtLogin()
        }
        .onReceive(NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)) { _ in
            settingsStore.refreshLaunchAtLogin()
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

