using CrossPaste.FFI;

namespace CrossPaste.Core;

public readonly record struct PixelRect(int X, int Y, int Width, int Height);

/// <summary>
/// Exact 1:1 geometry, layout, and tag color constants ported from Kotlin
/// <c>DesktopAppSize.kt</c>, <c>PasteTypeColors.kt</c>, and <c>EditableTagChip.kt</c>.
/// On Windows WinUI 3, Compose <c>1 dp == 1 epx</c>.
/// </summary>
public readonly record struct SearchWindowMetrics
{
    public const double MinHeight = 250.0;
    public const double MaxHeight = 420.0;
    public const double DefaultHeight = 332.0;

    public const double TopBarHeight = 64.0;
    public const double Padding = 16.0;
    public const double SideTitleHeightRatio = 60.0 / 252.0;
    public const double DefaultCardSize = DefaultHeight - TopBarHeight - Padding;
    public const double DefaultCardTitleHeight = DefaultCardSize * SideTitleHeightRatio;
    public const double DefaultCardTitleFontSize = 15.0;
    public const double DefaultCardTimeFontSize = 12.0;
    public const double DefaultCardTitleSpacing = 2.0;
    public const double CardCornerRadius = 10.0;
    public const double SelectionBorderWidth = 3.0;
    public const double BottomBarHeight = 60.0;

    public const double MaxSideIconWidthRatio = 0.45;
    public const double FallbackHeaderDividerHeight = 0.5;
    public const double SourceHeaderSubtitleAlpha = 0.78;
    public const double DetailSourceHeaderSubtitleAlpha = 0.85;
    public const double DetailFallbackBadgeSize = 32.0;
    public const double DetailFallbackBadgeCornerRadius = 9.0;
    public const double DetailFallbackBadgeGlyphSize = 19.0;

    public const double TagChipHeight = 32.0;
    public const double TagAddChipMinWidth = 44.0;
    public const string DefaultNewTagName = "Unnamed";

    // Kotlin ToStartView.kt exact sizing & hover opacity (xxxLarge=36, xLarge=20, xxLarge=32)
    public const double ToStartButtonSize = 36.0;
    public const double ToStartIconSize = 20.0;
    public const double ToStartEndMargin = 32.0;
    public const double ToStartBottomMargin = 32.0 + Padding;
    public const double ToStartIdleOpacity = 0.5;
    public const double ToStartHoverOpacity = 1.0;
    public const int ToStartScreenThreshold = 3;

    // Kotlin SearchTrailingIcon.kt exact menu sizing (AppUISize: xxLarge=32, tiny3X=4, tiny4X=2, tiny2X=6, small3X=10)
    public const double TypeFilterMenuMinWidth = 148.0;
    public const double TypeFilterMenuRowHeight = 32.0;
    public const double TypeFilterMenuVerticalPadding = 4.0;
    public const double TypeFilterMenuItemHorizontalMargin = 4.0;
    public const double TypeFilterMenuItemVerticalMargin = 2.0;
    public const double TypeFilterMenuCornerRadius = 6.0;
    public const double TypeFilterMenuVerticalGap = 4.0;

    /// <summary>
    /// Ordered paste type choices matching Kotlin <c>PasteSelectionViewModel.pasteTypeChoices</c>.
    /// </summary>
    public static readonly PasteKind?[] FilterTypeChoices =
    [
        null,
        PasteKind.Text,
        PasteKind.Html,
        PasteKind.Rtf,
        PasteKind.Url,
        PasteKind.Image,
        PasteKind.File,
        PasteKind.Color,
    ];

    /// <summary>
    /// Exact Kotlin <c>PasteTag.colors</c> ARGB swatch palette.
    /// </summary>
    public static readonly long[] DefaultTagColors =
    [
        0xFFFF_3B30,
        0xFFFF_9500,
        0xFFFF_CC00,
        0xFF4C_D964,
        0xFF00_7AFF,
        0xFFAF_52DE,
        0xFFFF_2D55,
        0xFF8E_8E93,
    ];

    public SearchWindowMetrics() : this(DefaultHeight)
    {
    }

    public SearchWindowMetrics(double searchWindowHeight)
    {
        var metrics = CrosspasteFfiMethods.ComputeSearchWindowMetrics(searchWindowHeight);
        WindowHeight = metrics.WindowHeight;
        CardSize = metrics.CardSize;
        CardTitleHeight = metrics.CardTitleHeight;
        CardContentHeight = metrics.CardContentHeight;
        CardTitleFontSize = metrics.CardTitleFontSize;
        CardTimeFontSize = metrics.CardTimeFontSize;
        CardTitleSpacing = metrics.CardTitleSpacing;
    }

    public double WindowHeight { get; }
    public double CardSize { get; }
    public double CardTitleHeight { get; }
    public double CardContentHeight { get; }
    public double CardTitleFontSize { get; }
    public double CardTimeFontSize { get; }
    public double CardTitleSpacing { get; }

    public static double ClampHeight(double height) =>
        double.IsNaN(height) ? DefaultHeight : Math.Clamp(height, MinHeight, MaxHeight);

    /// <summary>
    /// Computes exact <c>sideCardCrop</c>-proportioned bleed squircle icon metrics for fallback
    /// card headers from <c>crosspaste-ui-core::layout_metrics</c>, with a managed offline fallback.
    /// </summary>
    public static FallbackCardHeaderIconMetrics ComputeFallbackHeaderIconMetrics(double cardTitleHeight)
    {
        try
        {
            return CrosspasteFfiMethods.ComputeFallbackHeaderIconMetrics(cardTitleHeight);
        }
        catch (Exception ex) when (
            ex is DllNotFoundException
            || (ex is TypeInitializationException tie
                && tie.InnerException is DllNotFoundException or EntryPointNotFoundException))
        {
            return CreateFallbackHeaderIconMetrics(cardTitleHeight);
        }
    }

    public static FallbackCardHeaderIconMetrics CreateFallbackHeaderIconMetrics(double cardTitleHeight)
    {
        var safeH = double.IsFinite(cardTitleHeight) && cardTitleHeight > 0.0
            ? cardTitleHeight
            : DefaultCardTitleHeight;
        const double bleedCrop = 0.12;
        const double visibleHeightRatio = 1.0 - 2.0 * bleedCrop; // 0.76
        const double visibleWidthRatio = 1.0 - bleedCrop;        // 0.88
        const double iconInsetFraction = 0.072;
        var virtualCanvas = safeH / visibleHeightRatio;
        var slotWidth = Math.Round(safeH * (visibleWidthRatio / visibleHeightRatio), MidpointRounding.AwayFromZero);
        var virtualSize = virtualCanvas * (1.0 - 2.0 * iconInsetFraction);
        var bodyBleed = Math.Max(0.0, (virtualSize - safeH) * 0.5);
        var visibleBodyWidth = virtualSize - bodyBleed;
        var leadingInset = Math.Max(0.0, slotWidth - visibleBodyWidth);
        var cornerRadius = virtualSize * 0.255;
        var glyphSize = Math.Round(safeH * 0.54, MidpointRounding.AwayFromZero);
        var glyphTrailingPadding = bodyBleed * 0.45 * 2.0;
        return new FallbackCardHeaderIconMetrics(
            SlotWidth: slotWidth,
            SlotHeight: safeH,
            VirtualSize: virtualSize,
            LeadingInset: leadingInset,
            CornerRadius: cornerRadius,
            GlyphSize: glyphSize,
            GlyphTrailingPadding: glyphTrailingPadding,
            BorderWidth: 1.0);
    }

    /// <summary>
    /// Computes the bottom-docked, full-width window rectangle in physical screen pixels
    /// on the active monitor, matching Kotlin <c>DesktopAppSize.getSearchWindowState</c>.
    /// </summary>
    public static PixelRect BottomDockedPixelRect(
        PixelRect monitorBounds,
        double dpiScale,
        double searchWindowHeight = DefaultHeight) =>
        BottomDockedPixelRect(
            monitorBounds,
            monitorBounds,
            dpiScale,
            searchWindowHeight,
            coverTaskbar: true);

    /// <summary>
    /// Computes the bottom-docked window rectangle in physical screen pixels on the active
    /// monitor. When <paramref name="coverTaskbar"/> is <c>true</c>, the window spans the full
    /// <paramref name="monitorBounds"/> width and docks to the monitor's bottom edge; when
    /// <c>false</c>, it docks inside <paramref name="workArea"/> so bottom taskbars remain below
    /// the window, left/right taskbars are cleared horizontally, and top taskbars stay unaffected.
    /// </summary>
    public static PixelRect BottomDockedPixelRect(
        PixelRect monitorBounds,
        PixelRect workArea,
        double dpiScale,
        double searchWindowHeight = DefaultHeight,
        bool coverTaskbar = false)
    {
        var targetBounds = !coverTaskbar && workArea.Width > 0 && workArea.Height > 0
            ? workArea
            : monitorBounds;
        var safeScale = dpiScale > 0 ? dpiScale : 1.0;
        var metrics = new SearchWindowMetrics(searchWindowHeight);
        var pixelHeight = Math.Max(1, (int)Math.Round(metrics.WindowHeight * safeScale));
        var clampedHeight = Math.Min(pixelHeight, Math.Max(1, targetBounds.Height));
        return new PixelRect(
            X: targetBounds.X,
            Y: targetBounds.Y + targetBounds.Height - clampedHeight,
            Width: Math.Max(1, targetBounds.Width),
            Height: clampedHeight);
    }

    /// <summary>
    /// Determines whether the Windows Search Window should auto-hide on <c>WM_ACTIVATE (WA_INACTIVE)</c>.
    /// Keeps the window open while modal children (Bubble Editor, Paste Detail dialog) or in-process
    /// popups/flyouts (excluding the Management Window) hold activation, and dismisses when focus
    /// moves to the desktop, taskbar, Management Window, or any external application.
    /// </summary>
    public static bool ShouldDismissSearchWindowOnDeactivate(
        bool isPanelVisible,
        bool isQuitting,
        bool isBubbleVisible,
        bool isDetailDialogOpen,
        nint searchHwnd,
        nint managementHwnd,
        nint effectiveTargetHwnd,
        bool isTargetOwnedByCurrentProcess,
        bool isColorPickerOpen = false,
        bool isCardDragActive = false)
    {
        if (isQuitting || !isPanelVisible || isBubbleVisible || isDetailDialogOpen || isColorPickerOpen || isCardDragActive)
        {
            return false;
        }

        if (effectiveTargetHwnd != 0 && effectiveTargetHwnd == searchHwnd)
        {
            return false;
        }

        if (effectiveTargetHwnd != 0
            && effectiveTargetHwnd != managementHwnd
            && isTargetOwnedByCurrentProcess)
        {
            return false;
        }

        return true;
    }

    /// <summary>
    /// Computes symmetric left/right column widths and centered search field width for a given
    /// search window width in effective pixels (epx), matching Kotlin's <c>600..800</c> centered
    /// search field with graceful fallback on narrower displays.
    /// </summary>
    public static (double SideWidth, double SearchWidth) TopBarColumnWidths(double totalWidth)
    {
        var cols = CrosspasteFfiMethods.SearchWindowTopBarColumnWidths(totalWidth);
        return (cols.SideWidth, cols.SearchWidth);
    }

    /// <summary>
    /// Computes the total height of the type-filter dropdown menu matching Kotlin
    /// <c>SearchTrailingIcon.kt</c> (<c>vertical padding 4</c> + <c>itemCount * 32</c>).
    /// </summary>
    public static double TypeFilterMenuHeight(int itemCount)
    {
        var count = Math.Max(1, itemCount);
        return TypeFilterMenuVerticalPadding * 2.0 + count * TypeFilterMenuRowHeight;
    }

    /// <summary>
    /// Computes the popup position in root-window coordinates so the type-filter menu aligns with
    /// the trailing edge of the search field and opens <see cref="TypeFilterMenuVerticalGap"/> epx
    /// below it, flipping above the search field only when the bottom edge would clip.
    /// </summary>
    public static (double X, double Y) TypeFilterMenuPosition(
        double searchLeft,
        double searchTop,
        double searchRight,
        double searchBottom,
        double rootWidth,
        double rootHeight,
        double menuWidth,
        double menuHeight,
        bool isRightToLeft = false)
    {
        const double edgeMargin = 8.0;
        const double bottomMargin = 4.0;

        var rawX = isRightToLeft ? searchLeft : (searchRight - menuWidth);
        var maxX = Math.Max(edgeMargin, rootWidth - menuWidth - edgeMargin);
        var x = Math.Clamp(rawX, edgeMargin, maxX);

        var belowY = searchBottom + TypeFilterMenuVerticalGap;
        double y;
        if (belowY + menuHeight <= rootHeight - bottomMargin)
        {
            y = belowY;
        }
        else
        {
            // Flip cleanly above the search field when the window height is too compact
            // (e.g. near the 250 epx minimum) so the menu never overlaps the search bar or clips.
            y = searchTop - menuHeight - TypeFilterMenuVerticalGap;
        }

        return (x, y);
    }

    /// <summary>
    /// Computes the next default tag color from <paramref name="maxSortOrder"/>, matching Kotlin
    /// <c>PasteTag.createDefaultPasteTag</c>.
    /// </summary>
    public static long DefaultTagColorForNextSortOrder(long maxSortOrder) =>
        CrosspasteFfiMethods.DefaultTagColorForNextSortOrder(maxSortOrder);

    /// <summary>
    /// Returns high-contrast dark or white foreground ARGB for a given background ARGB, matching
    /// Kotlin <c>ColorAccessibility.getBestTextColor()</c>.
    /// </summary>
    public static uint BestTextColorArgb(uint backgroundArgb) =>
        CardColorAccessibility.BestTextColorArgb(backgroundArgb);

    public static string DefaultTypeTitle(PasteKind kind) =>
        CrosspasteFfiMethods.DefaultPasteKindTitle(kind);

    public static string FormatFileSize(long sizeBytes)
    {
        if (sizeBytes < 1024)
        {
            return $"{Math.Max(0, sizeBytes)} B";
        }
        if (sizeBytes < 1024 * 1024)
        {
            return $"{sizeBytes / 1024.0:0.#} KB";
        }
        if (sizeBytes < 1024L * 1024 * 1024)
        {
            return $"{sizeBytes / (1024.0 * 1024.0):0.#} MB";
        }
        return $"{sizeBytes / (1024.0 * 1024.0 * 1024.0):0.##} GB";
    }
}

public enum TagChipEdge
{
    Rest,
    Hovered,
    Selected,
}

/// <summary>
/// 1:1 port of Kotlin <c>TagChipPalette</c> / <c>rememberTagChipPalette</c> (<c>EditableTagChip.kt</c>).
/// Tag chip fills are flattened onto the opaque app surface so they remain crisp pastel pills over
/// the translucent search window backdrop.
/// </summary>
public readonly record struct TagChipPalette(
    uint AccentArgb,
    uint ContentArgb,
    uint ContainerArgb,
    uint SelectedContainerArgb,
    uint RestBorderArgb,
    uint CloseIconArgb)
{
    public uint BorderArgb(TagChipEdge edge) => edge == TagChipEdge.Rest ? RestBorderArgb : AccentArgb;

    public static double BorderWidth(TagChipEdge edge) => edge switch
    {
        TagChipEdge.Rest => 1.0,
        TagChipEdge.Hovered => 1.5,
        TagChipEdge.Selected => 2.0,
        _ => 1.0,
    };

    /// <summary>
    /// Crescent bottom-lip depth in effective pixels matching Kotlin <c>EditableTagChip.kt</c>
    /// (<c>animatedLip</c>) and macOS <c>TagChipEdge.lipDepth</c>.
    /// </summary>
    public static double LipDepth(TagChipEdge edge) => edge switch
    {
        TagChipEdge.Hovered => 1.0,
        TagChipEdge.Selected => 1.0,
        _ => 0.0,
    };

    public static TagChipPalette Resolve(long tagColor, bool isDark, uint surfaceArgb)
    {
        var resolved = CrosspasteFfiMethods.ResolveTagChipPalette(tagColor, isDark, surfaceArgb);
        return new TagChipPalette(
            AccentArgb: resolved.AccentArgb,
            ContentArgb: resolved.ContentArgb,
            ContainerArgb: resolved.ContainerArgb,
            SelectedContainerArgb: resolved.SelectedContainerArgb,
            RestBorderArgb: resolved.RestBorderArgb,
            CloseIconArgb: resolved.CloseIconArgb);
    }

    public static uint WithAlpha(uint argb, double alpha)
    {
        var clamped = Math.Clamp(alpha, 0.0, 1.0);
        var a = (uint)Math.Round(clamped * 255.0);
        return (a << 24) | (argb & 0x00FF_FFFFu);
    }

    /// <summary>
    /// Interpolates two sRGB ARGB colors in the Oklab color space, matching Jetpack Compose's
    /// <c>androidx.compose.ui.graphics.lerp</c>.
    /// </summary>
    public static uint LerpArgb(uint start, uint stop, double fraction) =>
        CrosspasteFfiMethods.LerpOklabArgb(start, stop, fraction);

    public static uint CompositeOver(uint foregroundArgb, uint backgroundArgb) =>
        CrosspasteFfiMethods.CompositeOverArgb(foregroundArgb, backgroundArgb);
}

/// <summary>
/// Pure viewport-anchoring helper matching Kotlin <c>SidePasteboardContentView.kt</c>:
/// resets scroll to 0 on query/filter changes, keeps scroll pinned at 0 when new items are
/// prepended at the start of the strip, and preserves the visible card anchor when scrolled away.
/// </summary>
public static class CardStripViewportAnchor
{
    private const double StartPinThresholdEpx = 0.5;

    public static double? ComputeAdjustedScrollOffset(
        IReadOnlyList<long> previousIds,
        IReadOnlyList<long> nextIds,
        bool generationChanged,
        double currentHorizontalOffset,
        double cardSize,
        double spacing = SearchWindowMetrics.Padding)
    {
        if (generationChanged)
        {
            return 0.0;
        }

        if (previousIds.Count == 0 || nextIds.Count == 0)
        {
            return null;
        }

        var previousFirstId = previousIds[0];
        if (nextIds[0] == previousFirstId)
        {
            return null;
        }

        var prependedCount = -1;
        for (var i = 1; i < nextIds.Count; i++)
        {
            if (nextIds[i] == previousFirstId)
            {
                prependedCount = i;
                break;
            }
        }

        if (prependedCount <= 0)
        {
            return null;
        }

        if (currentHorizontalOffset <= StartPinThresholdEpx)
        {
            return 0.0;
        }

        var stride = Math.Max(1.0, cardSize + spacing);
        return currentHorizontalOffset + prependedCount * stride;
    }

    /// <summary>
    /// Computes per-card horizontal slide start offsets (in epx, positive = from trailing side)
    /// for cards that shifted toward index 0 after a same-generation in-place removal (e.g.
    /// deleting a clipboard card). Returns an empty dictionary on query/filter changes, live
    /// prepends, or when no items were removed.
    /// </summary>
    public static Dictionary<long, double> ComputeRemovalSlideShifts(
        IReadOnlyList<long> previousIds,
        IReadOnlyList<long> nextIds,
        bool generationChanged,
        double cardSize,
        double spacing = SearchWindowMetrics.Padding)
    {
        var result = new Dictionary<long, double>();
        if (generationChanged || previousIds.Count == 0 || nextIds.Count == 0)
        {
            return result;
        }

        var prevIndexById = new Dictionary<long, int>(previousIds.Count);
        for (var i = 0; i < previousIds.Count; i++)
        {
            prevIndexById.TryAdd(previousIds[i], i);
        }

        // If a brand-new card appeared at index 0 (live prepend), do not treat as an in-place removal.
        if (!prevIndexById.ContainsKey(nextIds[0]))
        {
            return result;
        }

        var nextIdSet = new HashSet<long>(nextIds);
        var removedCount = 0;
        for (var i = 0; i < previousIds.Count; i++)
        {
            if (!nextIdSet.Contains(previousIds[i]))
            {
                removedCount++;
            }
        }

        if (removedCount == 0)
        {
            return result;
        }

        var stride = Math.Max(1.0, cardSize + spacing);
        for (var newIdx = 0; newIdx < nextIds.Count; newIdx++)
        {
            var id = nextIds[newIdx];
            if (prevIndexById.TryGetValue(id, out var oldIdx))
            {
                if (oldIdx > newIdx)
                {
                    result[id] = (oldIdx - newIdx) * stride;
                }
            }
            else if (newIdx > 0)
            {
                // Newly refilled trailing card entering from the right after a deletion on page 1.
                result[id] = removedCount * stride;
            }
        }

        return result;
    }

    public static bool ShouldShowToStart(
        double horizontalOffset,
        double viewportWidth,
        double cardSize,
        double spacing = SearchWindowMetrics.Padding)
    {
        var stride = Math.Max(1.0, cardSize + spacing);
        var visibleCount = Math.Max(1, (int)Math.Floor(Math.Max(1.0, viewportWidth) / stride));
        var firstVisibleIndex = (int)Math.Floor(Math.Max(0.0, horizontalOffset) / stride);
        return firstVisibleIndex >= visibleCount * SearchWindowMetrics.ToStartScreenThreshold;
    }
}
