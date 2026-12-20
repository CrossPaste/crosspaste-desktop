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

## Parity Checklist

- [x] **Shared (`crosspaste-ui-core` / `crosspaste-ffi`)**: WebView-free `RichTextDocument` HTML converter (`parse_html_to_rich_text` / `rich_text_to_html` / `normalize_rich_text_document`) and CAS-guarded `PasteContentEditor` commands (`load_paste_for_edit` / `update_paste_text_content` / `update_paste_rich_text_content`)
- [x] **macOS**: Bubble Editor (`480×360` + `24×12` bottom tail, modal barrier & attention flash, native `NSTextView` plain-text and `RichTextDocument` HTML editors, floating toolbar + Save FAB, Search Window notification toasts)
- [x] **macOS**: Floating Paste Panel (`300×420` non-activating rounded acrylic panel, `44` rows, repeat-press guard, lingering overlay scrollbar, embedded toasts) & Edge Button (`48×48`/`36×36`, draggable across displays, fullscreen auto-suppression, right-click context menu), full Tray menu parity (`Devices`, `Settings`, `Extension`, `Shortcut Keys`, `About`, `Check for Updates` — opens Releases page matching Main Window until in-app update service is ported, `FAQ`, `Quit`)
- [x] **Windows**: Floating Paste Panel (`300×420` borderless non-activating WinUI 3 always-active rounded acrylic panel on Windows 11 with subtle glass rim & DWM drop shadow / opaque rounded card fallback on Windows 10, `44` rows, lingering overlay vertical scrollbar, cursor pagination, repeat-press guard, embedded toasts) & Edge Button (`48×48`/`36×36` per-pixel-alpha non-activating layered window with brand gradient + white CrossPaste glyph, hover/open opacity animation, cross-monitor DPI-aware dragging, `500 ms` Z-order fullscreen auto-suppression + `ShowPastePanel` reveal, Win32 right-click context menu preserving focus), Notification toasts & full Tray menu parity
- [x] **Windows**: Bubble Editor (`480×360` + `24×12` bottom tail GDI-clipped owned top-most window, Search Window modal barrier & 2× `90 ms` attention flash with system beep, plain-text `TextBox` and WebView-free WinUI 3 `RichEditBox` ↔ `RichTextDocument` editors with 50-entry bounded undo/redo, floating pill toolbar + Save FAB, CAS persistence, and Search Window notification toasts)
- [x] **Linux**: Full SNI Tray menu parity (`Open Search Window`, `Devices`, `Settings`, `Extension`, `Shortcut Keys`, `About`, `Check for Updates`, `FAQ`, `Quit` with live Fluent localization) and `NotificationHost` toast overlays in Search Window and Main Window
- [x] **Linux**: Bubble Editor (`480×360` + `24×12` bottom tail Cairo-drawn speech bubble, X11 card-anchored positioning & scroll tracking with 100 ms scroll-out auto-hide, Search Window modal barrier + 2× `90 ms` primary outline attention flash & beep, native `GtkTextView` plain-text and WebView-free `RichTextDocument` HTML editors with Bold/Italic/Underline/Strikethrough toggles, 50-entry bounded undo/redo, floating pill toolbar + Save FAB, CAS persistence, and native Color Picker dialog), Floating Paste Panel (`300×420` opaque square window, `44` rows, live `subscribe_history` + tail pagination, 500 ms repeat-press guard, 1000 ms lingering scrollbar, embedded toasts) & Edge Button (`48×48`/`36×36` CrossPaste brand gradient circle + white glyph, 800 ms Linux hover hold, cross-display X11 dragging, 500 ms X11 fullscreen stack suppression, focus-dismissed `PastePanelMenuWindow`)
