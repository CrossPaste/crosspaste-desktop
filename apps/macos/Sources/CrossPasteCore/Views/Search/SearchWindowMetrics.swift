import AppKit
import CrossPasteFFI
import Foundation
import SwiftUI

/// Exact 1:1 geometry and theme color constants ported from Kotlin `DesktopAppSize.kt` and
/// `PasteTypeColors.kt`. On macOS, Compose `1 dp == 1 pt`.
public struct SearchWindowMetrics: Equatable, Sendable {
    public static let minHeight: CGFloat = 250
    public static let maxHeight: CGFloat = 420
    public static let defaultHeight: CGFloat = 332

    public static let topBarHeight: CGFloat = 64
    public static let padding: CGFloat = 16
    public static let sideTitleHeightRatio: CGFloat = 60.0 / 252.0
    public static let defaultCardSize: CGFloat = defaultHeight - topBarHeight - padding
    public static let defaultCardTitleHeight: CGFloat = defaultCardSize * sideTitleHeightRatio
    public static let defaultCardTitleFontSize: CGFloat = 15
    public static let defaultCardTimeFontSize: CGFloat = 12
    public static let defaultCardTitleSpacing: CGFloat = 2
    public static let cardCornerRadius: CGFloat = 10
    public static let selectionBorderWidth: CGFloat = 3
    public static let bottomBarHeight: CGFloat = 60
    /// Subtle bottom hairline divider separating quiet tinted fallback headers from card body.
    public static let fallbackHeaderDividerHeight: CGFloat = 0.5
    /// Preferred subtitle opacity over recognized app-sourced colored headers.
    public static let sourceHeaderSubtitleAlpha: Double = 0.78
    /// Preferred metadata/subtitle opacity over recognized app-sourced colored detail headers.
    public static let detailSourceHeaderSubtitleAlpha: Double = 0.85
    /// Detail sheet fallback squircle badge geometry (`32×32`, radius `9`, glyph `19`).
    public static let detailFallbackBadgeSize: CGFloat = 32
    public static let detailFallbackBadgeCornerRadius: CGFloat = 9
    public static let detailFallbackBadgeGlyphSize: CGFloat = 19
    /// Maximum fraction of `cardSize` a top-right source icon may occupy so wide/panoramic icons
    /// still leave room for the card title and relative time.
    public static let maxSideIconWidthRatio: CGFloat = 0.45

    public let windowHeight: CGFloat
    public let cardSize: CGFloat
    public let cardTitleHeight: CGFloat
    public let cardContentHeight: CGFloat
    public let cardTitleFontSize: CGFloat
    public let cardTimeFontSize: CGFloat
    public let cardTitleSpacing: CGFloat
    public let cardTitleEditorHeight: CGFloat

    public static func clampHeight(_ height: CGFloat) -> CGFloat {
        CGFloat(CrossPasteFFI.clampSearchWindowHeight(height: Double(height)))
    }

    public init(searchWindowHeight: CGFloat = SearchWindowMetrics.defaultHeight) {
        let m = CrossPasteFFI.computeSearchWindowMetrics(
            searchWindowHeight: Double(searchWindowHeight)
        )
        self.windowHeight = CGFloat(m.windowHeight)
        self.cardSize = CGFloat(m.cardSize)
        self.cardTitleHeight = CGFloat(m.cardTitleHeight)
        self.cardContentHeight = CGFloat(m.cardContentHeight)
        self.cardTitleFontSize = CGFloat(m.cardTitleFontSize)
        self.cardTimeFontSize = CGFloat(m.cardTimeFontSize)
        self.cardTitleSpacing = CGFloat(m.cardTitleSpacing)
        self.cardTitleEditorHeight = CGFloat(m.cardTitleEditorHeight)
    }

    /// Computes the bottom-docked, full-width frame on the active screen in AppKit coordinates
    /// (bottom-left origin, Y pointing up), matching Kotlin `DesktopAppSize.getSearchWindowState`.
    public static func bottomDockedFrame(screenFrame: NSRect, searchWindowHeight: CGFloat) -> NSRect {
        let metrics = SearchWindowMetrics(searchWindowHeight: searchWindowHeight)
        return NSRect(
            x: screenFrame.minX,
            y: screenFrame.minY,
            width: screenFrame.width,
            height: metrics.windowHeight
        )
    }

    /// Contrast-verified (`>= 4.5:1`) title and subtitle foreground colors for a source-recognized
    /// card or detail header painted with `argb`, sourced directly from `crosspaste-ui-core::theme`.
    public static func sourceCardHeaderTextColors(
        forBackgroundArgb argb: Int32,
        preferredSubtitleAlpha: Double
    ) -> SourceCardHeaderTextColors {
        CrossPasteFFI.sourceCardHeaderTextColors(
            backgroundArgb: UInt32(bitPattern: argb),
            preferredSubtitleAlpha: preferredSubtitleAlpha
        )
    }

    /// Fallback card/detail header visual style (Quiet Tinted Surface + floating squircle badge)
    /// sourced directly from `crosspaste-ui-core::theme`.
    public static func fallbackCardHeaderStyle(for kind: PasteKind, isDark: Bool) -> FallbackCardHeaderStyle {
        CrossPasteFFI.fallbackCardHeaderStyle(kind: kind, isDark: isDark)
    }

    /// Exact `sideCardCrop`-proportioned bleed squircle icon metrics for `titleHeight`, matching
    /// `SideAppSourceIcon`'s trailing `88:76` footprint (`crosspaste-ui-core::layout_metrics`).
    public static func fallbackHeaderIconMetrics(forTitleHeight titleHeight: CGFloat) -> FallbackCardHeaderIconMetrics {
        CrossPasteFFI.computeFallbackHeaderIconMetrics(cardTitleHeight: Double(titleHeight))
    }

    /// Fallback card header ARGB values sourced from the shared Rust `ThemePalette`
    /// (`crosspaste-ui-core::theme`), aligned with `FallbackCardHeaderStyle.bgBottom`.
    public static func headerBackgroundArgb(for kind: PasteKind, isDark: Bool) -> Int32 {
        Int32(bitPattern: fallbackCardHeaderStyle(for: kind, isDark: isDark).bgBottom)
    }

    public static func headerBackgroundColor(for kind: PasteKind, isDark: Bool) -> Color {
        ColorFormatting.swiftUIColor(fromArgb: headerBackgroundArgb(for: kind, isDark: isDark))
    }

    /// Default paste-type icon foreground/background ARGB colors sourced from the
    /// shared Rust `ThemePalette`, with a matching Slate fallback for `.unknown` cards.
    public static func defaultTypeIconColors(
        for kind: PasteKind,
        isDark: Bool
    ) -> (foregroundArgb: Int32, backgroundArgb: Int32) {
        let icons = CrossPasteTheme.resolve(isDark: isDark).palette.pasteTypeIcons
        let pair: IconColorPair
        switch kind {
        case .text: pair = icons.text
        case .image: pair = icons.image
        case .file: pair = icons.file
        case .url: pair = icons.url
        case .color: pair = icons.color
        case .html: pair = icons.html
        case .rtf: pair = icons.rtf
        case .unknown:
            pair = isDark
                ? IconColorPair(bgColor: 0xFF33_3E4F, color: 0xFFCB_D5E1)
                : IconColorPair(bgColor: 0xFFF1_F5F9, color: 0xFF47_5569)
        }
        return (Int32(bitPattern: pair.color), Int32(bitPattern: pair.bgColor))
    }

    /// Returns black or white for best readability against an ARGB background, matching Kotlin
    /// `ColorAccessibility.getBestTextColor()`.
    public static func bestTextColor(forBackgroundArgb argb: Int32) -> Color {
        CardColorAccessibility.bestTextColor(forBackgroundArgb: argb)
    }

    public static func defaultTypeTitle(for kind: PasteKind) -> String {
        CrossPasteFFI.defaultPasteKindTitle(kind: kind)
    }

    public static func symbolName(for kind: PasteKind?) -> String {
        guard let kind else { return "square.grid.2x2" }
        switch kind {
        case .text: return "doc.text"
        case .html: return "chevron.left.forwardslash.chevron.right"
        case .url: return "link"
        case .rtf: return "doc.richtext"
        case .image: return "photo"
        case .file: return "folder"
        case .color: return "paintpalette"
        case .unknown: return "doc"
        }
    }

    /// Exact Kotlin `PasteTypeExt.kt` / `SearchTrailingIcon.kt` Material Symbols icon mapping.
    public static func icon(for kind: PasteKind?) -> CrossPasteIcon {
        guard let kind else { return .category }
        switch kind {
        case .text, .unknown: return .title
        case .image: return .image
        case .file: return .docs
        case .url: return .link
        case .color: return .palette
        case .html: return .code
        case .rtf: return .article
        }
    }

    /// Icon rendered inside fallback card and detail header squircle badges, giving `.unknown`
    /// its own clipboard glyph (`.contentPaste`) distinct from `.text` (`.title`).
    public static func fallbackHeaderIcon(for kind: PasteKind) -> CrossPasteIcon {
        switch kind {
        case .unknown: return .contentPaste
        default: return icon(for: kind)
        }
    }

    /// Ordered paste type choices matching Kotlin `PasteSelectionViewModel.pasteTypeChoices`.
    public static let filterTypeChoices: [PasteKind?] = [
        nil, .text, .html, .rtf, .url, .image, .file, .color,
    ]

    /// Unified pill height for tag chips, inline editable tag chips, and the trailing `+` button,
    /// matching Kotlin `AppUISize.xxLarge` (`32 dp`).
    public static let tagChipHeight: CGFloat = 32

    /// Minimum width for the pill-shaped `+` add-tag button so it stays wider than tall (`Capsule`),
    /// matching Kotlin `AssistChip` (`height = 32 dp`, horizontal label padding + `16 dp` icon).
    public static let tagAddChipMinWidth: CGFloat = 44

    /// Computes symmetric left/right column widths and centered search field width for a given
    /// search window width. Wide displays match Kotlin's `600...800 pt` centered search field;
    /// narrow displays shrink the search field first so the left quick-paste hints and right tag
    /// bar (including existing tags and the `+` button) never collapse to zero width.
    public static func topBarColumnWidths(forWindowWidth totalWidth: CGFloat) -> (sideWidth: CGFloat, searchWidth: CGFloat) {
        let cols = CrossPasteFFI.searchWindowTopBarColumnWidths(totalWidth: Double(totalWidth))
        return (CGFloat(cols.sideWidth), CGFloat(cols.searchWidth))
    }

    /// Default name prefilled for an inline new tag chip, matching Kotlin `copywriter.getText("unnamed")`.
    public static let defaultNewTagName: String = "Unnamed"

    /// Exact Kotlin `PasteTag.colors` ARGB swatch palette.
    public static let defaultTagColors: [Int64] = [
        0xFFFF_3B30,
        0xFFFF_9500,
        0xFFFF_CC00,
        0xFF4C_D964,
        0xFF00_7AFF,
        0xFFAF_52DE,
        0xFFFF_2D55,
        0xFF8E_8E93,
    ]

    /// Computes the next default tag color from `maxSortOrder`, matching Kotlin `PasteTag.createDefaultPasteTag`.
    public static func defaultTagColor(forNextSortOrder maxSortOrder: Int64) -> Int64 {
        CrossPasteFFI.defaultTagColorForNextSortOrder(maxSortOrder: maxSortOrder)
    }
}

/// Visual interaction edge state for a tag chip, matching Kotlin `TagChipEdge` (`EditableTagChip.kt`).
public enum TagChipEdge: Equatable, Sendable {
    case rest
    case hovered
    case selected

    public var borderWidth: CGFloat {
        switch self {
        case .rest: return 1.0
        case .hovered: return 1.5
        case .selected: return 2.0
        }
    }

    public var lipDepth: CGFloat {
        switch self {
        case .rest: return 0
        case .hovered, .selected: return 1.0
        }
    }
}

/// 1:1 port of Kotlin `TagChipPalette` / `rememberTagChipPalette` (`EditableTagChip.kt`).
///
/// Tag chip fills are flattened onto the opaque app surface rather than left translucent so they
/// remain crisp, legible pastel pills over the acrylic/Liquid Glass search window backdrop.
public struct TagChipPalette: Equatable, Sendable {
    public let accentArgb: UInt32
    public let contentArgb: UInt32
    public let containerArgb: UInt32
    public let selectedContainerArgb: UInt32
    public let restBorderArgb: UInt32
    public let closeIconArgb: UInt32

    public var accent: Color { Color(argb: accentArgb) }
    public var content: Color { Color(argb: contentArgb) }
    public var container: Color { Color(argb: containerArgb) }
    public var selectedContainer: Color { Color(argb: selectedContainerArgb) }
    public var restBorder: Color { Color(argb: restBorderArgb) }
    public var closeIcon: Color { Color(argb: closeIconArgb) }

    public func borderColor(for edge: TagChipEdge) -> Color {
        edge == .rest ? restBorder : accent
    }

    public static func resolve(
        tagColor: Int64,
        theme: CrossPasteTheme
    ) -> TagChipPalette {
        resolve(
            tagColor: tagColor,
            isDark: theme.isDark,
            surfaceArgb: theme.palette.scheme.surface
        )
    }

    public static func resolve(
        tagColor: Int64,
        isDark: Bool,
        surfaceArgb: UInt32
    ) -> TagChipPalette {
        let resolved = CrossPasteFFI.resolveTagChipPalette(
            tagColor: tagColor,
            isDark: isDark,
            surfaceArgb: surfaceArgb
        )
        return TagChipPalette(
            accentArgb: resolved.accentArgb,
            contentArgb: resolved.contentArgb,
            containerArgb: resolved.containerArgb,
            selectedContainerArgb: resolved.selectedContainerArgb,
            restBorderArgb: resolved.restBorderArgb,
            closeIconArgb: resolved.closeIconArgb
        )
    }

    public static func withAlpha(_ argb: UInt32, alpha: Double) -> UInt32 {
        let clamped = min(max(alpha, 0), 1)
        let a = UInt32((clamped * 255.0).rounded())
        return (a << 24) | (argb & 0x00FF_FFFF)
    }

    /// Interpolates two sRGB ARGB colors in the Oklab color space, matching Jetpack Compose's
    /// `androidx.compose.ui.graphics.lerp(start, stop, fraction)`.
    public static func lerpArgb(_ start: UInt32, _ stop: UInt32, fraction: Double) -> UInt32 {
        CrossPasteFFI.lerpOklabArgb(startArgb: start, stopArgb: stop, fraction: fraction)
    }

    public static func compositeOver(foregroundArgb: UInt32, backgroundArgb: UInt32) -> UInt32 {
        CrossPasteFFI.compositeOverArgb(foregroundArgb: foregroundArgb, backgroundArgb: backgroundArgb)
    }
}
