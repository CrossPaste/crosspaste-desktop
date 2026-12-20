# Search Window (`CrossPaste Search`) 1:1 Parity Spec

The primary clipboard history overlay invoked by global shortcut or tray click.

## Kotlin Source Map (`~/crosspaste-desktop`)

| Responsibility | Kotlin Source Path |
|---|---|
| Window geometry & dynamic card sizing | `app/src/desktopMain/kotlin/com/crosspaste/app/DesktopAppSize.kt` |
| Window show/hide, focus handoff, paste-to-previous-app | `app/src/desktopMain/kotlin/com/crosspaste/app/DesktopAppWindowManager.kt`, `MacAppWindowManager.kt`, `WinAppWindowManager.kt`, `LinuxAppWindowManager.kt` |
| Native window host & focus session | `app/src/desktopMain/kotlin/com/crosspaste/ui/SearchWindow.kt`, `SearchWindowFocusSession.kt`, `MacSearchWindowFocusSession.kt` |
| Root layout & key routing | `app/src/desktopMain/kotlin/com/crosspaste/ui/search/side/SideSearchWindowContent.kt`, `SearchWindowKeys.kt` |
| Top bar (left target app, center search, right tags/settings) | `app/src/desktopMain/kotlin/com/crosspaste/ui/search/side/SideSearchInputView.kt`, `app/src/desktopMain/kotlin/com/crosspaste/ui/search/QuickPasteView.kt` |
| Type filter dropdown inside search field | `app/src/desktopMain/kotlin/com/crosspaste/ui/search/SearchTrailingIcon.kt` |
| Tag bar, inline editing, long-press drag reorder | `app/src/desktopMain/kotlin/com/crosspaste/ui/search/side/SearchTagsView.kt`, `EditableTagChip.kt` |
| Horizontal card list, wheel scroll, scrollbar, Top-9 | `app/src/desktopMain/kotlin/com/crosspaste/ui/paste/side/SidePasteboardContentView.kt`, `ToStartView.kt` |
| Keyboard focus highlight ring | `app/src/desktopMain/kotlin/com/crosspaste/ui/search/KeyboardHighlightRing.kt` |

## Window Geometry & Background

- **Position**: Docked to the **bottom edge of the active display** (display containing the last recorded global mouse press via `nativeMousePressed` in `DesktopAppSize.kt`, falling back to `defaultScreenDevice` when none is recorded), spanning full display width:
  - `width = display.bounds.width`
  - `height = config.searchWindowHeight.coerceIn(250, 420)` (default `332`)
  - `x = display.bounds.x`
  - `y = display.bounds.y + display.bounds.height - height` (AppKit bottom-left origin: `y = screen.frame.minY`)
- **Derived card metrics**:
  - `topBarHeight = 64`
  - `padding = 16`
  - `cardSize = height - 64 - 16` (square; default `252 × 252`)
  - `cardTitleHeight = cardSize * (60 / 252)` (default `60`)
  - `cardContentHeight = cardSize - cardTitleHeight` (default `192`)
- **Window chrome & background**:
  - Borderless, non-activating floating panel (`canBecomeKey = true`, `canBecomeMain = false`), joins all spaces / fullscreen auxiliary on macOS.
  - Background: macOS uses native translucent blur material; Windows 11 22H2+ uses acrylic/mica blur with `generalBackground.copy(alpha = 0.3f)`; older Windows & Linux use opaque `generalBackground`.
- **Notifications**: `NotificationHost(subtractWindowDecoration = false)` overlays inside the search window so toasts while the search window is open remain visible.

## Top Bar (`SideSearchInputView.kt`, Height = `64`)

Horizontal 3-section `Row`:

1. **Left flexible region (`weight(1f)`, `padding(start = 32)`)**:
   - When `prevAppName != null`:
     - Label: `"<paste_to> <prevAppName>"` (`tipsTextStyle`)
     - `8` gap + `QuickPasteView`: clickable keycap `Enter` + `/` + clickable keycap `<double_click>` (clicking either pastes the selected item).
   - Flexible spacer pushing optional right-aligned hints next to the search box:
     - `TutorialButton()` when `firstLaunchCompleted && config.showTutorial` (`18` trailing gap).
     - Windows portable-zip only: `"update_now"` button when a newer version is available.

2. **Center search field (`widthIn(min = 600, max = 800)`, `padding(vertical = 12)`, corner radius `8`)**:
   - Leading icon: `Search` glyph tinted with `primary`.
   - Single-line text input (`search_clipboard` placeholder, IME composition safe, tracks `isSearchCaretAtEnd`).
   - On window open: resets search query (`resetSearch()`), resets scroll to index 0, selects index 0.
   - Trailing icon (`SearchTrailingIcon.kt`, `padding(horizontal = 10)`):
     - Icon-only trigger showing the active `PasteType` glyph or `Category` (all types) glyph.
     - Opens a **non-focusable popup** (`offset y = 48`, corner radius `6`, shadow `14`) listing: `All`, `Text`, `HTML`, `RTF`, `URL`, `Image`, `File`, `Color` (`32` row height, active filter highlighted with `secondaryContainer`, keyboard highlight with `KeyboardHighlightRing`).

3. **Right flexible region (`weight(1f)`, `padding(end = 32)`)**:
   - `14` leading gap → `SearchTagsView` (`weight(1f)`):
     - Horizontal `LazyRow` (`horizontalArrangement = spacedBy(8)`, `contentPadding = horizontal 4`).
     - Each tag chip: color dot + name, active selection highlight, click toggles tag filter, double-click/context-menu enters inline `EditableTagChip` rename (blank name on inline commit deletes in Kotlin; native dialog/inline must guard against accidental deletion), **200 ms press-and-hold horizontal drag reorder** with center-crossed-center swap and `scale 1.05` lift effect.
     - Trailing `+` circular `AddTagChip` (`height = 32`) creates a new tag inline.
   - `14` gap → optional `Cancel Cut` pill (`height = 20`, radius `4`, `Undo` icon + `"cancel_cut"`) when `pendingCutPasteId != null`.
   - `Settings` icon button (opens Main Window navigated to `Settings` and hides Search Window), wrapped in a focusable `KeyboardHighlightRing` target.

## Horizontal Card Strip (`SidePasteboardContentView.kt`)

- Outer padding: `padding(bottom = 16)`.
- Horizontal `LazyRow` of square cards (`cardSize × cardSize`):
  - Leading `16` spacer before every card + trailing `16` spacer after the last card.
  - Mouse vertical scroll wheel translates `scrollDelta.y * 50` into horizontal scroll while preserving native horizontal trackpad gestures.
  - Auto-pagination: when `items.size - lastVisibleIndex < visibleCount`, loads next page; shows centered `CircularProgressIndicator` (`32` diameter) in a `cardSize`-wide slot while `!loadAll`.
  - Prepend anchoring: if scrolled at index `0` offset `0` when a new item arrives, stays pinned to index `0`; if scrolled away, preserves viewport anchor.
  - Auto-scroll on selection change: smoothly scrolls newly selected card into view.
  - Empty state: `PasteEmptyScreenView` centered when `items.isEmpty()`.
  - Bottom `HorizontalScrollbar`: `6` thick, radius `4`, auto-hides `1000 ms` after scroll ends (`alpha 0.48` unhovered, full contrast hovered).
  - `ToStartView`: appears at bottom-right (`padding(end = 32, bottom = 32)`) when `firstVisibleItemIndex >= visibleCount * 3`; `36 × 36` circular button (`alpha 0.5` idle → `1.0` hover) with left arrow icon that smoothly scrolls back to index `0`.

## Keyboard Navigation (`SearchWindowKeys.kt`)

Focus zones in `Tab` order (`Shift+Tab` reverses; entering Tag Bar from right lands on `+` chip):
`SEARCH_INPUT` → `TYPE_FILTER` → `TAG_BAR` → `SETTINGS` → `PASTE_LIST`

| Zone | Key | Action |
|---|---|---|
| `SEARCH_INPUT` | `↓` | Focus `PASTE_LIST` |
| `SEARCH_INPUT` | `→` (caret at end, no composition, no modifiers) | Focus `TYPE_FILTER` |
| `TYPE_FILTER` (closed) | `Enter` / `Space` | Open type filter popup |
| `TYPE_FILTER` (closed) | `←` / `↑` · `→` · `↓` | Focus `SEARCH_INPUT` · `TAG_BAR` · `PASTE_LIST` |
| `TYPE_FILTER` (open) | `↑` / `↓` · `Enter`/`Space` | Move highlight · Confirm type |
| `TAG_BAR` | `←` / `→` · `Enter`/`Space` · `↓` | Highlight prev/next tag · Activate tag/add · Focus `PASTE_LIST` |
| `SETTINGS` | `←` · `Enter`/`Space` · `↓` | Focus `TAG_BAR` (end) · Open Settings · Focus `PASTE_LIST` |
| `PASTE_LIST` / `SEARCH_INPUT` (`KeyPhase.BUBBLE`, unconsumed keys) | `←` / `→` or `Ctrl+P` / `Ctrl+N` | Select previous / next card |
| `PASTE_LIST` / `SEARCH_INPUT` (`KeyPhase.BUBBLE`, unconsumed keys) | `↑` | Focus `SEARCH_INPUT` |
| `PASTE_LIST` / `SEARCH_INPUT` (`KeyPhase.BUBBLE`, unconsumed keys) | `Enter` | Paste selected item (`toPaste()`, default write scope; does not distinguish `Shift`) |
| `PASTE_LIST` | Hold `Ctrl` · `Ctrl+1..9` | Show `#1..#9` badges · Quick-paste top-9 card |
| Global | `Esc` | Close popup/bubble/detail if open, else dismiss Search Window and restore focus to previous app |

## Parity Checklist

- [x] **macOS**: Bottom-docked full-width frame (`250..420`, default `332`), `64` top bar, `252×252` horizontal card strip, type filter menu, tag filter/create/rename/delete, vertical wheel → horizontal scroll, `Ctrl+1..9` quick paste, IME protection
- [x] **macOS**: `QuickPasteView` clickable keycaps, Settings button in top bar, `ToStartView` (>3 screens), `Tab` 5-zone focus navigation + `KeyboardHighlightRing`, tag long-press drag reorder, `Cancel Cut` pill
- [x] **macOS**: Fluent 10-locale i18n strings & RTL layout direction (`LocaleStore`)
- [x] **macOS**: Settings button navigation to Main Window (`MainWindowController`)
- [x] **macOS**: `Shift`+click ordered multi-selection + sequential `1000 ms` multi-paste on `Enter` / `QuickPasteView`, and first-launch `TutorialButton` in the top bar
- [x] **Windows**: Bottom-docked full-width WinUI 3 Search Window (`250..420`, default `332`), `64` 3-section top bar (`Paste to <app>` + `QuickPasteView` keycaps + first-launch pulsing `TutorialButton`, centered search field, type filter popup, pastel tag bar with inline create/rename/color/delete and 200 ms press-and-hold drag reorder, `Cancel Cut` pill, Settings trigger to `600×700` Main Window), horizontal square card strip, vertical wheel → horizontal scroll, auto-pagination, `ToStartView`, 5-zone `Tab` focus navigation, `Ctrl+1..9` quick paste, `Shift`+click ordered multi-selection + sequential `1000 ms` multi-paste on `Enter` / `QuickPasteView`, Fluent i18n + RTL, Windows 11 DWM blur backdrop
- [x] **Linux**: Horizontal borderless full-width GTK4 Search Window (`250..420`, default `332`, `CrossPaste Search`), bottom-docked on active monitor under X11 (with normal-window fallback on compositors without bottom-edge positioning), `64` 3-section top bar (`Paste to <prevAppName>` via X11 `_NET_ACTIVE_WINDOW` + `QuickPasteView` keycaps + first-launch `TutorialButton`, centered `600..800` search field with IME protection, non-focusable `SearchTrailingIcon` 8-type popup, horizontal tag bar with inline create/rename/color/delete and 200 ms press-and-hold drag reorder, `Cancel Cut` pill, Settings button navigating to the `600×700` Main Window), horizontal square card strip with vertical wheel → horizontal scroll, auto-pagination spinner, prepend anchoring, `ToStartView` (>3 screens), 5-zone `Tab` focus navigation + `KeyboardHighlightRing`, `Ctrl+1..9` quick paste with held-modifier release wait, X11 focus-restore (`_NET_ACTIVE_WINDOW` source=2 + KWin hide-then-await fallback) + `XTEST` synthetic paste and native Wayland `org.freedesktop.portal.RemoteDesktop` auto-paste (persisting `linuxRemoteDesktopRestoreToken`, hiding Search Window + 150 ms focus return delay, sequential `1000 ms` multi-paste, `update_create_time = true` from Search Window vs. `false` from Quick Paste Panel, degrading cleanly to localized manual-paste copy when the portal is unavailable or declined), global X11 `GrabKey` and Wayland `org.freedesktop.portal.GlobalShortcuts` dispatch for all 10 actions (with live updates & paste-injection suppression), Fluent 10-locale i18n + RTL, dynamic light/dark `ThemePalette` CSS, and `NotificationHost` toast overlay with sound cues
