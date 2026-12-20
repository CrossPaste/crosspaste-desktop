# Kotlin Desktop UI 1:1 Parity Specifications

This directory documents the exact window placement, sizing, layout hierarchy, colors, typography, and interaction contracts of the Kotlin Compose Desktop app (`~/crosspaste-desktop`).

Use these specifications before implementing or reviewing any UI surface in `apps/macos` (SwiftUI + AppKit), `apps/windows` (WinUI 3), or `apps/linux` (GTK4). Small leaf controls (buttons, text fields, switches, menus, scrollbars, focus rings, backdrop materials) may keep each platform's native style, while **window placement, window size/proportions, and displayed content/structure must match Kotlin 1:1**.

## Document Index

| Document | UI Surfaces Covered | Primary Kotlin Entry Points (`~/crosspaste-desktop`) |
|---|---|---|
| [search-window.md](search-window.md) | Bottom full-width Search Window (`CrossPaste Search`), top bar, type filter popup, tag bar, horizontal card strip, keyboard navigation | `DesktopAppSize.kt`, `SearchWindow.kt`, `SideSearchWindowContent.kt`, `SideSearchInputView.kt`, `SearchTrailingIcon.kt`, `SearchTagsView.kt`, `SidePasteboardContentView.kt`, `SearchWindowKeys.kt` |
| [paste-cards.md](paste-cards.md) | Square `252×252` paste cards, colored header & icon color extraction, inline title edit, all 7 type previews, Top-9 badge, context menu, drag & drop | `SidePasteItemView.kt`, `SidePasteLayoutView.kt`, `SidePasteTitleView.kt`, `TitleEditCommitter.kt`, `SidePreviewView.kt`, `*SidePreviewView.kt`, `Top9IndexView.kt`, `DesktopPasteMenuService.kt` |
| [main-window-and-settings.md](main-window-and-settings.md) | Centered `600×700` Main Window (`CrossPaste`), `160` sidebar + `440` content, Devices/Pairing, Settings, Shortcuts, Extensions, Import/Export, Changelog, About | `MainWindow.kt`, `CrossPasteMainWindowContent.kt`, `MainMenuView.kt`, `DesktopScreenProvider.kt`, `ui/devices/*`, `ui/settings/*`, `ui/extension/*` |
| [bubble-editor-and-paste-panel.md](bubble-editor-and-paste-panel.md) | `480×360` Bubble Editor (`CrossPaste Editor`), edge-docked Floating Button + `300×420` Quick Paste Panel, Tray icon/menu, Notifications | `BubbleWindow.kt`, `ui/paste/edit/*`, `PastePanelButtonWindow.kt`, `PastePanelWindow.kt`, `PastePanelContent.kt`, `TrayView.kt`, `MenuHelper.kt`, `NotificationHost.kt` |

## Window Inventory (`DesktopAppSize.kt` & `DesktopAppWindowManager.kt`)

All measurements below are in density-independent logical units: Compose `1 dp` = macOS `1 pt` = Windows `1 epx` = Linux GTK4 `1 logical px`.

| Window | Title | Placement | Default Size | Notes |
|---|---|---|---|---|
| Search Window | `CrossPaste Search` | Active display bottom edge, full width (`x = bounds.x`, `y = bottom - h`) | `screen.width × 332` (`250..420`) | Non-activating; slides/shows on active display containing cursor |
| Main Window | `CrossPaste` | Centered on default screen (`Alignment.Center`) | `600 × 700` (`160` sidebar + `1` divider + `440` content) | Height clamped to `usableHeight - 32` when usable height ≥ `200` |
| Bubble Editor | `CrossPaste Editor` | Anchored above the edited card in Search Window | `480 × 360` body + `24 × 12` bottom tail (`12` corner radius) | Modal over Search Window; flashes on attention request |
| Paste Panel Button | `CrossPaste Paste Panel Button` | Right edge of active usable screen, vertically centered (`16` inset) | `48 × 48` (`normal`) or `36 × 36` (`small`) | Non-activating, draggable, auto-suppressed over fullscreen apps |
| Paste Panel | `CrossPaste Paste Panel` | Beside floating button (left if fits, else right; `16` gap, clamped) | `300 × 420` (`44` row height) | Non-activating quick list |

## Shared Design Tokens

### Spacing & Corner Radii (`app/src/commonMain/kotlin/com/crosspaste/ui/theme/AppUISize.kt`)

| Token | Value | Common Usage |
|---|---|---|
| `tiny6X` | `0.5` | Hairline card border |
| `tiny5X` | `1` | Dividers (`VerticalDivider`, `HorizontalDivider`) |
| `tiny4X` | `2` | Menu item spacing, Top-9 corner radius |
| `tiny3X` | `4` | Small chip/scrollbar radius, inner horizontal padding |
| `tiny2X` | `6` | Icon button radius, progress stroke, badge dot |
| `tiny` | `8` | Standard gap, search field radius, sidebar horizontal padding |
| `small3X` | `10` | **Paste card corner radius**, icon-to-label gap |
| `small2X` | `12` | Text preview padding, search box vertical padding, menu item padding |
| `small` | `14` | Small icon size, top-bar horizontal spacing |
| `medium` | `16` | **Search window padding**, card spacing, card header leading padding |
| `large` | `18` | Primary sidebar icon size, type menu icon |
| `large2X` | `20` | Cancel-cut pill height, Top-9 badge width |
| `xLarge` | `24` | To-start arrow icon |
| `xxLarge` | `32` | Top-bar outer padding, add-tag chip height, main-window clamp margin |
| `xxxLarge` | `36` | Primary sidebar menu row height, To-start button diameter |
| `xxxxLarge` | `48` | Type filter popup Y-offset, normal floating paste button |
| `huge` | `60` | URL/File card bottom solid bar height, device row height |
| `enormous` | `64` | **Search top bar height**, window decoration height |

### Paste Type Header Colors

Source: `app/src/commonMain/kotlin/com/crosspaste/ui/base/PasteTypeColors.kt`

| `PasteKind` | Light Header (`lightSideBarColors`) | Dark Header (`darkSideBarColors`) | Type Icon (`sideIconColors`) |
|---|---|---|---|
| `Color` | `#FFFFE1E3` | `#FFF9656B` | `#FFFFABAE` |
| `File` | `#FFFBEF92` | `#FFE3B220` | `#FFFDDB72` |
| `Html` | `#FFEFD6FF` | `#FF7158C4` | `#FFC68EFD` |
| `Image` | `#FF9FDB91` | `#FF005F53` | `#FF40A578` |
| `Rtf` | `#FFFFD6C9` | `#FFE36A6A` | `#FFFF9B9B` |
| `Text` | `#FFB6DCF4` | `#FF2C5F9A` | `#FF578FCA` |
| `Url` | `#FFB2DAA8` | `#FF236952` | `#FF67AE6E` |

Note: When a paste has a cached `source` app icon, Kotlin overrides the header background with the dominant color extracted by `DesktopIconColorExtractor` (`app/src/desktopMain/kotlin/com/crosspaste/image/DesktopIconColorExtractor.kt`) and computes black/white foreground via `ColorAccessibility.getBestTextColor()`.

### Typography (`app/src/desktopMain/kotlin/com/crosspaste/ui/theme/DesktopAppUIFont.kt`)

- `sidePasteTitleTextStyle`: Material `titleMedium` (16 pt medium)
- `sidePasteTimeTextStyle`: `bodySmall`, `FontWeight.Light`, `12 pt`
- `detailPasteTextStyle`: SansSerif Normal, `16 pt`, lineHeight `1.25 em`
- `keyboardCharTextStyle`: Material `labelMedium` (Top-9 `#1..#9` badge)
- `tooltipTextStyle`: Material `bodySmall`

## Workflow for macOS / Windows / Linux Parity

1. Pick one doc section (e.g., `search-window.md` → Top Bar, or `paste-cards.md` → Dynamic Icon Color & Inline Title Edit).
2. Read the exact Kotlin source files listed in that doc's **Kotlin Source Map**.
3. Check whether any missing data/command belongs in `crosspaste-ui-core` + `crosspaste-ffi` first so all three shells share it.
4. Implement in the target shell (`apps/macos`, `apps/windows`, or `apps/linux`), keeping window placement, sizing, and content 1:1 while using native leaf controls.
5. Update the parity status checkboxes in the corresponding spec doc when landing a PR.
