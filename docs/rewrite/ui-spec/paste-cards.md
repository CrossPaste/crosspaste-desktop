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

## Parity Checklist

- [x] **macOS**: Bottom-docked `252×252` square card (`10` radius, `3` selection border), `60` colored header (`lightSideBarColors`/`darkSideBarColors`), relative time, async thumbnail/icon cache, Top-9 `#1..#9` badge, basic previews for all 7 types, on-demand detail sheet (`⌘Y`), context menu (Paste / Copy / Quick Preview / Tags with checkmark / Delete)
- [x] **macOS**: Dynamic source-icon header color extraction (`DesktopIconColorExtractor`), bundled `CrossPaste.png` source icon installation, inline title rename (`TitleEditCommitter`), WebKit-free HTML/RTF preview rendering (`RichTextDocument` + `RichTextAttributedAdapter`), URL OpenGraph thumbnail, GIF animation & image resolution/size overlay, video file thumbnail, native macOS stacked file icons (`NSWorkspace` + `MultiFileIcon` geometry), `Cut` with 60s undo, Color picker edit (`update_paste_color`), RTF temp-file external open, Image/File `Edit`/`Open` OS handoff parity (Reveal in Finder vs. default app), native Vision OCR (`Extract Text` recording CrossPaste-sourced history items), `Sync to` submenu, card Drag & Drop to external apps, Bubble Editor (`Edit` for Text/HTML)
- [x] **macOS**: Plugin contributed menu items (`PluginsStore` + `PluginRepository` + `ProcessPluginRunner`, including submenu actions for multi-action plugins)
- [x] **macOS**: `Shift`+click ordered multi-selection (with double-tap suppression) and sequential `1000 ms` multi-paste (`HistoryStore` + `CardInteractionNSView` + `PasteActionController`)
- [x] **macOS**: Large file/image sync progress bar + full-card `LOADING` shimmer skeleton (`PasteSyncProgressManager` + `SyncProgressService` + `PreSidePreviewView` / `PasteProgressBarView` with `#FFC3FF93` fill and Reduce Motion / drag-snapshot safety)
- [x] **macOS**: Image clipboard 1:1 display parity (`SmartImageDisplayStrategy` for long screenshots / crop / fit + Retina decode sizing, `5 pt` `#E2E2E2`/`#FFFFFF` `TransparentBackgroundView`, off-main-thread EXIF-oriented `ImageMetadataCache` + per-image file size, pause-on-hide frame-by-frame `AnimatedImageSidePreviewView` with `20 ms` floor, `Broken_image` failure fallback, `CenteredFlowLayout` `ImageInfoLabelsView` with `FileUtils.formatBytes`, Material 3 `error`/`onError` `ImageCountBadgeView`, and `.svg` QuickLook fallback)
- [x] **macOS**: Remaining 6 clipboard card types 1:1 display parity (shared `pasteBackground`/`topBackground`/`importantColor`/`lightBorderColor` chrome + `CrossPasteIcon` default header icons + WCAG `CardColorAccessibility` contrast & alpha compositing; `BottomGradientView` `36 pt` 6-stop scrim; Text `16 pt` auto-shrink `15–16 pt` `20 pt` line height; HTML `truncate_html_for_preview` keeping styled previews for >16 KiB pastes + RTF on-demand detail load + `14 pt` / `1.25×` line height + theme-composited background; Color `24 pt` `#RRGGBBAA` with alpha-composited contrast; URL `SmartImageDisplayStrategy` OpenGraph preview + `UrlPreviewFallbackIconView` + `60 pt` `UrlBottomSolidView` with 60% middle-ellipsis URL truncation; File `FileCardMetadataCache` off-main `stat` + direct-child `file_count` + `96 pt` icon / `QLThumbnailGenerator` `VideoFilePreviewView` with persistent `60 pt` play overlay + `60 pt` `FileBottomSolidView` with `"in_folder · subtitle"`)
- [x] **Windows**: Square `252×252` WinUI 3 paste card (`10` radius, `3` selection border), `60` colored header (`ThemePalette`) + dynamic source-icon header color extraction (`IconColorExtractor`), inline title rename (`TitleEditCommitter`), relative time, source app icon / default rounded-left type icon badge, Top-9 `#1..#9` badge, context menu (Copy / Edit for Text & HTML / Cut / Open / Detail / Tags / Sync to / Delete), on-demand detail dialog (`Ctrl+Y`), Bubble Editor (`Edit` for Text/HTML)
- [x] **Windows**: All 7 clipboard card types 1:1 display parity + `LOADING` sync progress shimmer (`PreSidePreviewView` + `PasteProgressBar` `#FFC3FF93` via `SyncProgressListenerBridge`; WCAG `CardColorAccessibility` + `BottomGradient` `36 epx` 6-stop scrim; Text `16 epx` / `20 epx` lh; HTML/RTF off-UI-thread `RichTextDocument` preview via `RichTextBlock` at `14 epx` / `1.25×` lh with on-demand >16 KiB RTF load; Color `24 epx` `#RRGGBBAA` with composited contrast; URL `SmartImageDisplayStrategy` OpenGraph + `PasteUrlIcon` fallback + `UrlBottomSolid` 60% middle ellipsis; Image `SmartImageDisplayStrategy` + `5 epx` checkerboard + pause-on-hide animated GIF/WebP + off-main EXIF metadata + `BrokenImage` fallback + centered `ImageInfoLabels` pills + Material 3 `Error` count badge; File/Video card-scoped off-main `FileCardMetadataCache` + `96 epx` stacked native Windows Shell icons + `VideosView` thumbnail with persistent `60 epx` play overlay + `FileBottomSolid`)
- [x] **Windows**: Card Drag & Drop to external apps (`DataPackage` with full detail fetch across all 7 types), `Shift`+click ordered multi-selection & sequential `1000 ms` multi-paste (`HistoryStore` + `PasteActionController` + `SerialClipboardWriteQueue`), Color picker edit (`ColorPickerDialog` + `UpdatePasteColor`), RTF external app open (`PrepareRtfTempFile`), and single-image open / multi-image Explorer reveal parity
- [x] **Windows**: Native Windows OCR (`Windows.Media.Ocr` `Extract text` recording CrossPaste-sourced history items with CJK spacing cleanup, EXIF orientation, oversized-image scaling, and multi-image joining) & Plugins runtime contributed context-menu actions (`PluginsStore` + `ProcessPluginRunner` with submenu actions for multi-action plugins and `openUrl` browser handoff)
- [x] **Linux**: Square `cardSize×cardSize` (default `252×252`) GTK4 paste card (`10` radius, `3` `importantColor` selection border, hover shadow), `60` colored header (`ThemePalette`) + off-thread K-means source-icon header color extraction (`extract_dominant_icon_color_from_rgba`) & WCAG 2.0 contrast ink, inline title rename (`decide_title_edit`), localized relative time, flush top-right full-height cropped source app icon (`source_icon_cropper` symmetric alpha-trim + 12% top/bottom/right bleed crop, 45% max-width cap, dedicated HiDPI-aware cache) / rounded-left `CrossPasteIcon` badge, Top-9 `#1..#9` badge, `LOADING` shimmer skeleton + live `#C3FF93` sync progress bar (`SubscribeSyncProgress`), all 7 clipboard card types 1:1 display parity (Text `16`/`15 px` 9-line + 6-stop `BottomGradient`; HTML & RTF WebKit-free `pango::AttrList` styled preview + theme-composited background; Color `24 px` `#RRGGBBAA` with translucent checkerboard & WCAG contrast; URL `SmartImageDisplayStrategy` OpenGraph preview + `Link` fallback + `60 px` `UrlBottomSolid` with 60% middle ellipsis; Image `5 px` `#E2E2E2`/`#FFFFFF` checkerboard + `SmartImageDisplayStrategy` + pause-on-hide animated GIF/WebP with `20 ms` floor + `BrokenImage` fallback + `error`/`on_error` count badge + centered `ImageInfoLabels` pills; File/Video off-thread `FileCardMeta` + stacked GIO/`CrossPasteIcon` icons + best-effort `ffmpegthumbnailer`/`ffmpeg` thumbnail with persistent `60 px` play overlay + `FileBottomSolid`), Drag & Drop source, `Ctrl+Y` detail dialog, 1:1 context menu (`Copy` / `Cut` 60s undo / `Edit` / `Open` / `Extract text` via Linux Tesseract OCR with CJK spacing cleanup & CrossPaste-sourced history recording / runnable Plugin actions & multi-action submenus with `openUrl` browser handoff / `Tags` / `Sync to` / `Delete`), Bubble Editor (`Edit` for Text/HTML), and native Color Picker edit (`update_paste_color`)
