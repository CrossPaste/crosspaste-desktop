# Bubble Editor, Floating Paste Panel, Tray & Notifications 1:1 Parity Spec

Secondary floating windows and system tray integration in Kotlin Desktop.

## Kotlin Source Map (`~/crosspaste-desktop`)

| Responsibility | Kotlin Source Path |
|---|---|
| Bubble editor window, speech-bubble shape & attention flash | `app/src/desktopMain/kotlin/com/crosspaste/ui/BubbleWindow.kt` |
| Plain-text & HTML rich-text editors + undo/redo history | `app/src/desktopMain/kotlin/com/crosspaste/ui/paste/edit/EditContentCommon.kt`, `PasteTextEditContentView.kt`, `PasteHtmlEditContentView.kt`, `TextEditHistory.kt` |
| Edge-docked floating Paste Panel button | `app/src/desktopMain/kotlin/com/crosspaste/ui/PastePanelButtonWindow.kt`, `ui/paste/panel/PastePanelButtonContent.kt`, `PastePanelMenuWindow.kt` |
| Floating quick Paste Panel (`300 × 420`) | `app/src/desktopMain/kotlin/com/crosspaste/ui/PastePanelWindow.kt`, `ui/paste/panel/PastePanelContent.kt`, `ui/model/PastePanelViewModel.kt` |
| Non-activating window helpers & fullscreen polling | `app/src/desktopMain/kotlin/com/crosspaste/ui/NonActivatingWindow.kt`, `app/FullscreenPolling.kt` |
| System tray icon & menu | `app/src/desktopMain/kotlin/com/crosspaste/ui/tray/TrayView.kt`, `ui/base/MenuHelper.kt` |
| Toast notifications & notification center | `app/src/desktopMain/kotlin/com/crosspaste/ui/NotificationHost.kt`, `ui/base/DesktopNotificationManager.kt`, `NotificationCard.desktop.kt`, `NotificationCenterContentView.kt` |

## Bubble Editor (`BubbleWindow.kt`)

- **Title**: `"CrossPaste Editor"`
- **Geometry (`DesktopAppSize.kt`)**:
  - Body size: `480 × 360`
  - Corner radius: `12`
  - Bottom triangular tail: `24` wide × `12` high, pointing downward toward the edited card in the Search Window (`tailCenterFraction` clamped inside rounded corners).
- **Behavior**:
  - Anchored above the Search Window over the card being edited; modal relative to the Search Window (clicking the Search Window while the Bubble is open calls `requestBubbleAttention()` to bring the bubble to front and flash it).
  - Closing the Search Window also hides the Bubble Editor.
  - Native rich-text editing (per [ui-architecture.md](../ui-architecture.md#platform-integration)): uses native `NSTextView` (macOS) / `RichEditBox` (Windows) / `GtkTextView` (Linux) backed by a shared Rust `RichTextDocument` converter — no WebView.
  - Saving uses optimistic concurrency (`(paste_id, original_content_hash)`) via `SqlPasteDao::update_paste_content`; closing without edits leaves the stored row untouched.

## Floating Paste Panel & Edge Button (`PastePanelButtonWindow.kt`, `PastePanelWindow.kt`)

- **Floating Button (`CrossPaste Paste Panel Button`)**:
  - Size: `48 × 48` (`normal`) or `36 × 36` (`small`), configurable in Appearance settings.
  - Initial position: right edge of active usable screen (`x = usable.right - size - 16`), vertically centered (`y = usable.top + (usable.height - size) / 2`).
  - Non-activating, always-on-top, draggable across displays (remembers position for session; resets if display unplugged).
  - Secondary click (right-click) closes the Quick Paste Panel if open (`hidePastePanelWindow()`) and opens a context menu (`PastePanelButtonWindow.kt`: native `PopupMenu` on macOS, `WindowsPopupMenu` on Windows, `PastePanelMenuWindow` on Linux) with: `Show Main`, `Settings`, `Shortcut Keys`, divider, `Hide Paste Panel Button` (`showPastePanelButton = false`), divider, `Quit`.
  - Automatically suppressed (hidden) while a fullscreen app covers its display (`FullscreenPolling.kt`, 500 ms interval).
- **Quick Paste Panel (`CrossPaste Paste Panel`)**:
  - Size: `300 × 420`, row height `44`.
  - Position (`pastePanelPositionBeside` in `DesktopAppSize.kt`): placed to the left of the floating button with `16` gap if it fits on screen, otherwise to the right; top-aligned with the button and clamped to usable screen bounds.
  - Non-activating: never steals focus from the target app when clicking an item to paste.
  - Surface styling (`PastePanelContent.kt`): macOS translucent rounded acrylic (`alpha 0.6` over window blur); Windows opaque rounded card with hairline border; Linux opaque square window.
  - Vertical `LazyColumn` of recent items with source icon / type icon and single-line preview; scrollbar lingers `1000 ms` after scroll.

## System Tray (`TrayView.kt` & `MenuHelper.kt`)

- **Icon**:
  - macOS: monochrome template glyph (`crosspaste_mac_tray`) tinted dynamically to the menu bar appearance.
  - Windows / Linux: CrossPaste app icon.
- **Primary click**: toggles the Search Window (`hideMainWindow()` first on macOS; explicitly closes if already shown so KDE Plasma tray works reliably).
- **Context menu items** (in order):
  1. *(Windows portable-zip with new version only)* `Update to vX.Y.Z` + divider
  2. *(Linux only)* `Open Search Window` + divider
  3. `MenuHelper.menuItems`:
     - `Devices`, `Settings`, `Extension`, `Shortcut Keys`, `About` (each clears the navigation stack to that route and opens the Main Window)
     - `Check for Updates` (calls `tryTriggerUpdate()` directly rather than navigating to a Main Window route)
     - `FAQ` (opens the CrossPaste FAQ page in the default browser)
  4. Divider → `Quit` (clean shutdown releasing `app.lock`)

## Notifications (`NotificationHost.kt`)

- Width: `minWidth = 280`, `maxWidth = 400`.
- Mounted in both Main Window (below `64` window decoration) and Search Window (`subtractWindowDecoration = false`).
- Message types: `Info`, `Success`, `Warning`, `Error` (`MessageTypeColors.kt`).
