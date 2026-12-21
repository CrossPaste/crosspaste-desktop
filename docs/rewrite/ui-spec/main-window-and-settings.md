# Main Window, Devices/Pairing & Settings 1:1 Parity Spec

The management window (`CrossPaste`) opened from the tray menu, the search-window Settings button, or dialogs.

## Kotlin Source Map (`~/crosspaste-desktop`)

| Responsibility | Kotlin Source Path |
|---|---|
| Main window frame, sizing, clamping, always-on-top | `app/src/desktopMain/kotlin/com/crosspaste/ui/MainWindow.kt`, `app/DesktopAppSize.kt`, `ui/WindowDecoration.kt` |
| Two-column shell (`160` sidebar + `1` divider + `440` content) | `app/src/desktopMain/kotlin/com/crosspaste/ui/CrossPasteMainWindowContent.kt`, `MainMenuView.kt` |
| Route table & screen provider | `app/src/desktopMain/kotlin/com/crosspaste/ui/DesktopRoute.kt`, `DesktopScreenProvider.kt` |
| Devices list, pairing v3 PIN / token view, network warning | `app/src/desktopMain/kotlin/com/crosspaste/ui/devices/*` (`DesktopDeviceScope.kt`, `DesktopSyncScope.kt`, `MyDeviceMenuButton.kt`, `NetworkWarningDialog.kt`, `TokenInputRow.desktop.kt`) |
| Settings overview & general settings | `app/src/desktopMain/kotlin/com/crosspaste/ui/settings/SettingsContentView.kt`, `MainSettingsContentView.kt`, `Settings.desktop.kt` |
| Appearance (theme, font, search window height live preview, paste panel button size) | `app/src/desktopMain/kotlin/com/crosspaste/ui/settings/AppearanceSettingsContentView.kt`, `FontSettingItemView.kt` |
| Clipboard / pasteboard settings & source exclusions | `app/src/desktopMain/kotlin/com/crosspaste/ui/settings/ClipboardSettingsEntryView.kt`, `DesktopPasteboardSettingsContentView.kt`, `WindowsPasteboardSettingsContentView.kt`, `DesktopStoragePathManager.kt`, `MigrationStorageDialog.kt` |
| Network settings | `app/src/desktopMain/kotlin/com/crosspaste/ui/settings/DesktopNetworkSettingsContentView.kt` |
| Shortcuts & Accessibility permission dialog | `app/src/desktopMain/kotlin/com/crosspaste/ui/settings/ShortcutKeysContentView.kt`, `SetShortcutKeysDialog.kt`, `GrantAccessibilityDialog.kt` |
| Extensions, CLI tool & proxy | `app/src/desktopMain/kotlin/com/crosspaste/ui/extension/*` (`ExtensionContentView.kt`, `CliToolContentView.kt`, `ProxySection.kt`), `settings/InstallCliDialog.kt` |
| Notification center, Changelog, About, Share, Update dialog | `app/src/desktopMain/kotlin/com/crosspaste/ui/NotificationCenterContentView.kt`, `ChangeLogContentView.kt`, `AboutContentView.kt`, `app/src/commonMain/kotlin/com/crosspaste/ui/base/ShareContentView.kt`, `app/src/desktopMain/kotlin/com/crosspaste/share/*`, `UpdateAvailableDialog.kt` |

## Window Geometry (`DesktopAppSize.kt` & `CrossPasteMainWindowContent.kt`)

- **Title**: `"CrossPaste"`
- **Default size**: `600 × 700` (`mainMenuSize = 160 × 700`, `VerticalDivider = 1`, `mainContentSize = 440 × 700`).
- **Screen clamping**: If `usableScreenSize.height >= 200`, height is clamped to `min(700, usableScreenSize.height - 32)`. Width stays `600` (the two-column layout does not reflow). Re-clamped on every show while preserving user-dragged window position.
- **Position**: Centered on the default display (`Alignment.Center`) on initial show.
- **macOS Dock icon policy** (`MacAppWindowManager.kt`): Dock icon is visible iff `mainWindowVisible && config.showDockIcon`. Demoting to `.accessory` happens when the main window hides, never when the search window opens.
- **Top decoration area**: `windowDecorationHeight = 64` (includes title, back navigation on sub-pages, notification center button, and always-on-top pin toggle).
- **Overlays inside Main Window**: `NotificationHost`, `TokenView` (pairing PIN modal), `NetworkWarningDialogHost`, `UpdateDialogHost`.

## Sidebar Navigation (`MainMenuView.kt`, Width = `160`)

Vertically scrollable `Column` with `Arrangement.SpaceBetween` (bottom group pinned to bottom when height fits; scrolls when clamped):

- **Top primary group** (`padding(horizontal = 8)`, `spacedBy(2)`, item height `36`, icon `18`, font `14 pt`, corner radius `8`, active fill `primaryContainer`):
  1. `devices` (`Devices`)
  2. `pairing_code` (`PairingCode`)
  3. `settings` (`Settings`)
  4. `extension` (`Extension`)
- **Bottom secondary group** (`padding(horizontal = 8, bottom = 16)`, `spacedBy(2)`, compact item height `34`, icon `16`, font `13 pt`):
  - Conditional `network_warning` item (warning tint) when `networkDiagnosis.isLikelyBlocking()`.
  - `HorizontalDivider` (`1` thick).
  - Optional `TutorialButton` when `firstLaunchCompleted && config.showTutorial`.
  - `import`, `export`, `shortcut_keys`, `share`, `about`.
  - `change_log` (with `6 × 6` red dot badge when `lastSeenChangelogVersion < currentVersion`).
  - `check_for_updates` (triggers update check/flow).
  - `quit` (error tint; exits application cleanly).

## Key Content Screens (`440` Width)

- **Settings (`SettingsContentView.kt`)**:
  - `General` section (`MainSettingsContentView.kt`): language selector (10 locales + RTL for Persian), `Appearance` sub-page entry (theme, font, search window height slider `250..420` with non-activating live preview of the Search Window, floating paste panel button toggle & size `normal`/`small`), launch at startup switch (`enableAutoStartUp`), automatic update download switch (`autoDownloadUpdate`, hidden on Microsoft Store builds), and `About` sub-page entry (showing `v<displayVersion>`).
  - `Pasteboard` section (`ClipboardSettingsEntryView.kt`): three sub-page entries in order:
    1. `Pasteboard` (`PasteboardSettings`): capture toggle, skip pre-launch clipboard, primary-category-only paste, max non-file size, max backup file size, large-file destination, source app exclusion list & patterns, sync type toggles.
    2. `Network` (`NetworkSettings`): port, discovery, interface selection, encryption, relay.
    3. `Storage` (`StorageSettings`): storage path & migration dialog.
  - `Settings` row height: `40`.
- **Devices & Pairing (`ui/devices/*`)**:
  - Paired devices list (`deviceHeight = 60`), online/offline/syncing status, nearby discovered devices, pairing v3 6-digit PIN display/input (`tokenViewWidth = 320`), device removal.
- **Shortcuts (`ShortcutKeysContentView.kt`)**:
  - Global hotkey editor (`SetShortcutKeysDialog`, `dialogWidth = 360`) for Search Window, Paste Panel, and Paste actions, plus macOS Accessibility permission guidance (`GrantAccessibilityDialog`).
