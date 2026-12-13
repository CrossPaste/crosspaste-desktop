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
    /// Kotlin `SideDefaultPasteTypeIcon.kt`: `RoundedCornerShape(topStart = tiny2X, bottomStart = tiny2X)` (`tiny2X = 6.dp`).
    public static let defaultSideIconCornerRadius: CGFloat = 6
    /// Kotlin `SideDefaultPasteTypeIcon.kt`: `padding(start = tiny, end = tiny)` (`tiny = 8.dp`).
    public static let defaultSideIconHorizontalPadding: CGFloat = 8
    /// Kotlin `SideDefaultPasteTypeIcon.kt`: `size(xxxxLarge)` (`xxxxLarge = 48.dp`).
    public static let defaultSideIconSize: CGFloat = 48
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
        min(max(height, Self.minHeight), Self.maxHeight)
    }

    public init(searchWindowHeight: CGFloat = SearchWindowMetrics.defaultHeight) {
        let clamped = Self.clampHeight(searchWindowHeight)
        self.windowHeight = clamped
        self.cardSize = clamped - Self.topBarHeight - Self.padding
        self.cardTitleHeight = self.cardSize * Self.sideTitleHeightRatio
        self.cardContentHeight = self.cardSize - self.cardTitleHeight
        let titleScale = self.cardTitleHeight / Self.defaultCardTitleHeight
        self.cardTitleFontSize = Self.defaultCardTitleFontSize * titleScale
        self.cardTimeFontSize = Self.defaultCardTimeFontSize * titleScale
        self.cardTitleSpacing = Self.defaultCardTitleSpacing * titleScale
        self.cardTitleEditorHeight = (self.cardTitleFontSize * 1.4).rounded(.up)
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

    /// Fallback card header ARGB values sourced from the shared Rust `ThemePalette`
    /// (`crosspaste-ui-core::theme`), preserving a neutral Slate fallback for `.unknown` cards.
    public static func headerBackgroundArgb(for kind: PasteKind, isDark: Bool) -> Int32 {
        let sideBar = CrossPasteTheme.resolve(isDark: isDark).palette.pasteTypeSideBar
        let bits: UInt32
        switch kind {
        case .color: bits = sideBar.color
        case .file: bits = sideBar.file
        case .html: bits = sideBar.html
        case .image: bits = sideBar.image
        case .rtf: bits = sideBar.rtf
        case .text: bits = sideBar.text
        case .url: bits = sideBar.url
        case .unknown: bits = isDark ? 0xFF26_2E3B : 0xFFE2_E8F0
        }
        return Int32(bitPattern: bits)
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
        switch kind {
        case .text: return "Text"
        case .html: return "HTML"
        case .url: return "URL"
        case .rtf: return "RTF"
        case .image: return "Image"
        case .file: return "Files"
        case .color: return "Color"
        case .unknown: return "Item"
        }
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
        let width = max(0, totalWidth)
        let searchWidth: CGFloat
        if width >= 1800 {
            searchWidth = min(800, width - 1200)
        } else if width >= 1200 {
            searchWidth = 600
        } else {
            let targetSide = max(160, min(300, width * 0.275))
            searchWidth = max(240, min(600, width - targetSide * 2))
        }
        let clampedSearch = min(width, searchWidth)
        let sideWidth = max(0, (width - clampedSearch) / 2.0)
        return (sideWidth, clampedSearch)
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
        let nextOrder = maxSortOrder + 1
        let count = Int64(defaultTagColors.count)
        let index = Int(((nextOrder % count) + count) % count)
        return defaultTagColors[index]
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
        let accentBits = UInt32(bitPattern: Int32(truncatingIfNeeded: tagColor))
        let contentBits = isDark
            ? lerpArgb(accentBits, 0xFFFF_FFFF, fraction: 0.35)
            : lerpArgb(accentBits, 0xFF00_0000, fraction: 0.50)
        let containerBits = compositeOver(
            foregroundArgb: withAlpha(accentBits, alpha: isDark ? 0.22 : 0.16),
            backgroundArgb: surfaceArgb
        )
        let selectedContainerBits = compositeOver(
            foregroundArgb: withAlpha(accentBits, alpha: isDark ? 0.36 : 0.28),
            backgroundArgb: surfaceArgb
        )
        let restBorderBits = withAlpha(accentBits, alpha: isDark ? 0.45 : 0.40)
        let closeIconBits = withAlpha(contentBits, alpha: 0.75)

        return TagChipPalette(
            accentArgb: accentBits,
            contentArgb: contentBits,
            containerArgb: containerBits,
            selectedContainerArgb: selectedContainerBits,
            restBorderArgb: restBorderBits,
            closeIconArgb: closeIconBits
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
