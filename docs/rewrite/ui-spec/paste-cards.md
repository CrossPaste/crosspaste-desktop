# Paste Cards (`SidePasteItemView`) 1:1 Parity Spec

Every item in the bottom horizontal search strip renders as a square card (`cardSize × cardSize`, default `252 × 252`).

## Kotlin Source Map (`~/crosspaste-desktop`)

| Responsibility | Kotlin Source Path |
|---|---|
| Card shell, border, elevation, tap/double-tap, drag source | `app/src/desktopMain/kotlin/com/crosspaste/ui/paste/side/SidePasteItemView.kt` |
| Header + content + bottom overlay layout | `app/src/desktopMain/kotlin/com/crosspaste/ui/paste/side/preview/SidePasteLayoutView.kt` |
| Colored title bar, inline rename, relative time | `app/src/desktopMain/kotlin/com/crosspaste/ui/paste/side/preview/SidePasteTitleView.kt`, `TitleEditCommitter.kt` |
| Dynamic header color from source app icon | `app/src/desktopMain/kotlin/com/crosspaste/image/DesktopIconColorExtractor.kt` |
| Source app icon / type fallback icon | `app/src/desktopMain/kotlin/com/crosspaste/ui/base/SidePasteTypeIconView.kt` |
| Type dispatcher & loading placeholder | `app/src/desktopMain/kotlin/com/crosspaste/ui/paste/side/preview/SidePreviewView.kt`, `PreSidePreviewView.kt` |
| Text & bottom gradient | `app/src/desktopMain/kotlin/com/crosspaste/ui/paste/side/preview/TextSidePreviewView.kt`, `BottomGradient.kt` |
| Rich text (HTML / RTF) preview | `app/src/desktopMain/kotlin/com/crosspaste/ui/paste/side/preview/RichTextSidePreviewView.kt` |
| Color preview | `app/src/desktopMain/kotlin/com/crosspaste/ui/paste/side/preview/ColorSidePreviewView.kt` |
| URL & OpenGraph preview | `app/src/desktopMain/kotlin/com/crosspaste/ui/paste/side/preview/UrlSidePreviewView.kt` |
| Static & animated image preview | `app/src/desktopMain/kotlin/com/crosspaste/ui/paste/side/preview/ImageSidePreviewView.kt`, `StaticImageSidePreview.kt`, `AnimatedImageSidePreview.kt`, `SkiaAnimatedImageView.kt` |
| Files & single-video thumbnail preview | `app/src/desktopMain/kotlin/com/crosspaste/ui/paste/side/preview/FilesSidePreviewView.kt`, `VideoFilePreviewContent.kt` |
| Top-9 quick-paste badge (`#1..#9`) | `app/src/desktopMain/kotlin/com/crosspaste/ui/paste/side/preview/Top9IndexView.kt` |
| Context menu items & Cut undo | `app/src/desktopMain/kotlin/com/crosspaste/paste/DesktopPasteMenuService.kt` |

## Card Shell (`SidePasteItemView.kt`)

- **Size**: Square `cardSize × cardSize` (`searchWindowHeight - 64 - 16`, default `252 × 252`).
- **Shape & border**:
  - Corner radius: `10` (`small3XRoundedCornerShape`).
  - Unselected border: `0.5` hairline (`lightBorderColor`).
  - Selected border: `3` outer border in `importantColor` (shown identically whether search input or card list holds focus).
  - Card elevation: `0.8` default, `1` pressed, `3` hovered.
- **Pointer interactions**:
  - Single press: selects card (`Shift` + click toggles ordered multi-selection in `PasteSelectionViewModel`, keeping at least one card selected and pasting all selected cards sequentially with `1000 ms` intervals on `Enter` / `QuickPasteView`).
  - Double-tap (without `Shift`): quick-paste immediately (`quickPasteFromSearchWindow`).
  - Drag & Drop: threshold drag source producing the paste's clipboard flavors (`localOnly = true`) with a live card snapshot drag image.

## Card Header (`SidePasteTitleView.kt`, Height = `cardSize * 60 / 252`, Default `60`)

- **Source-recognized header** (when `pasteData.source` has a cached app icon and dominant color extraction succeeds):
  - **Background color**: Adaptive solid color extracted by `DesktopIconColorExtractor`.
  - **Foreground text color**: Resolved via shared `source_card_header_text_colors(background_argb, preferred_subtitle_alpha)` — picks whichever of black or white achieves higher WCAG contrast (`>= 4.58:1` across all sRGB colors), then composites the subtitle at `0.78` (cards) / `0.85` (detail) and raises opacity automatically up to `1.0` whenever needed so both title and subtitle satisfy WCAG AA (`>= 4.5:1`).
  - **Right (`SideAppSourceIcon`)**: Alpha-trimmed, 12%-bleed-cropped source app icon flush against the top-right edge spanning full `cardTitleHeight` (width capped at `0.45 × cardSize`).
- **Fallback header** (when no source app icon / dominant color is available — intentional v3 visual upgrade shared via `crosspaste-ui-core::FallbackCardHeaderStyle` & `compute_fallback_header_icon_metrics` across macOS, Windows, and Linux cards and detail views):
  - **Surface**: Subtle vertical quiet tinted gradient (`bg_top → bg_bottom`) per `PasteKind` in Light & Dark themes, separated from the card body by a `0.5` hairline `divider_color` stroke.
  - **Typography**: High-contrast neutral `title_color` (semibold) and muted `subtitle_color` (regular) meeting WCAG AA across all 8 `PasteKind`s.
  - **Right (`FallbackBleedHeaderIcon` on cards / `FallbackTypeBadge` in detail dialogs)**:
    - On cards: Source-style full-height bleed-cropped solid squircle icon flush against the trailing edge using the exact `sideCardCrop` `12%` canvas crop proportions (`88:76` slot footprint: `69 × 60` slot at default `60` height, `47 × 40.5` at compact `250` window height) with a `7.2%` macOS-icon transparent leading inset (`~5.2` at default `60` height) so the `67.6` squircle body (`0.255` corner ratio) preserves the full macOS app-icon corner curvature (`~3.8` top/bottom/trailing bleed) plus an unclipped soft drop shadow, a 135° tonal gradient, subtle top-leading gloss sheen, `1.0` inner rim stroke, and `32` (`22` compact) white glyph. `PasteKind::Unknown` maps to `ContentPaste` to stay distinct from `PasteKind::Text` (`Title`).
    - In detail dialogs: Floating `32 × 32` solid squircle badge (radius `9`, `19` white glyph) matching uncropped `32 × 32` source app icons in detail headers.
- **Layout (`padding(start = 16)`)**:
  - Left column (`weight(1f)`, vertically centered):
    - **Title**: `userEditName ?: localizedTypeName` (`sidePasteTitleTextStyle`, `15 pt` at default `60 pt` header height, scaled proportionally with `cardTitleHeight`; 1 line, ellipsis, tooltip on overflow). Clicking enters **inline single-line text editing** (auto-focused, select-all; `Enter` or blur commits via CAS `TitleEditCommitter`; blank reverts).
    - **Relative time**: `DateUtils.getRelativeTime(createTime)` (`sidePasteTimeTextStyle`, `12 pt` at default `60 pt` header height, scaled proportionally with `cardTitleHeight`), refreshed on window show without republishing history.
  - Right: Cropped source app icon or floating fallback squircle badge.

## Content Area (`SidePreviewView.kt`, Height = `cardSize - cardTitleHeight`, Default `192`)

| State / Type | Main Body | Bottom Overlay |
|---|---|---|
| `LOADING` (`PreSidePreviewView`) | Full-card shimmer skeleton (`pasteBackground` + `pasteShimmerColor`): top `60` bar shows `PasteProgressbar` (`#FFC3FF93` filled / `background` remaining) while active transfer progress exists or shimmer bar otherwise; bottom `16`-inset `16`-radius rounded shimmer block | None |
| `TEXT` (`TextSidePreviewView`) | `padding(12)`, up to `9` lines, ellipsis, auto-sized preview text | `BottomGradient` showing `"<N> characters"` |
| `HTML` / `RTF` (`RichTextSidePreviewView`) | Styled rich-text preview respecting extracted background color | `BottomGradient` with character count |
| `COLOR` (`ColorSidePreviewView`) | Full-bleed solid `Color(pasteColor.color)` with centered hex string (`headlineSmall`, contrast text color) | None |
| `URL` (`UrlSidePreviewView`) | OpenGraph preview image (`padding(bottom = 60)`) or fallback URL globe icon | `UrlBottomSolid` (`height = 60`, `topBackground`, `padding(horizontal = 8)`): optional OG title + URL (max 2 lines) |
| `IMAGE` (`ImageSidePreviewView`) | Smart aspect-fit/crop image preview (`StaticImageSidePreview` or `AnimatedImageSidePreview` for GIF/animated WebP) | Image resolution / format / file size info label |
| `FILE` (`FilesSidePreviewView`) | Single-video thumbnail (`VideoFilePreviewContent`) or file/multi-file icon with count `Badge` (`>1` files) | `FilesPreviewBottomBar` (`height = 60`): filename/count + optional external folder name |

## Top-9 Badge (`Top9IndexView.kt`)

- Shown on cards `index in 0..8` while `Ctrl` is held.
- Position: bottom-left overlay (`padding(start = 16, bottom = 8)`).
- Size: `20 × 16`, corner radius `2`, background `importantColor`, text `"#<index + 1>"` (`keyboardCharTextStyle`).

## Context Menu (`DesktopPasteMenuService.kt`)

Order of items by paste state/type:
1. **Primary actions**:
   - `TEXT` / `HTML`: `Copy`, `Edit` (opens Bubble Editor)
   - `COLOR` / `URL` / `RTF`: `Copy`, `Open`
   - `IMAGE`: `Copy`, `Cut` (only if owned/non-reference files; 60s undo window), `Edit`
   - `FILE`: `Copy`, `Cut` (only if owned files), `Open`
   - `LOADING`: `Copy`, divider, `Delete`
2. **Contributed actions** (`createContributedMenuItems`, registered in `DesktopPasteComponentModule.kt`): image OCR (`ExtractTextMenuContributor`) and plugin actions (`PluginMenuContributor`).
3. **Tags submenu**: lists all tags with color dot + `Check` icon for tags currently linked to this paste; clicking toggles the link (`switchPinPasteTag`). Shows `"no_tags"` when empty.
4. **Sync to submenu**: lists currently `CONNECTED` paired devices; clicking submits a targeted sync task. Shows `"no_connected_devices"` when empty.
5. Divider → **`Delete`** (`markDeletePasteData`).
