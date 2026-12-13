namespace CrossPaste.Core;

/// <summary>
/// Computed position and size of the sliding indicator thumb inside
/// <c>AnimatedSegmentedControl</c>.
/// </summary>
public readonly record struct SegmentedIndicatorGeometry(double OffsetX, double Width, double Height);

/// <summary>
/// Design tokens and geometry helpers mirroring Kotlin <c>AnimatedSegmentedControl.kt</c>
/// and macOS <c>AnimatedSegmentedControlMetrics</c> 1:1.
/// </summary>
public static class AnimatedSegmentedControlMetrics
{
    public const double TrackCornerRadius = 12.0;      // small2X
    public const double TrackPadding = 4.0;            // tiny3X
    public const double IndicatorCornerRadius = 8.0;   // tiny
    public const double ItemHorizontalPadding = 16.0;  // medium
    public const double ItemVerticalPadding = 8.0;     // tiny
    public const double LabelFontSize = 12.0;          // Material labelMedium
    public const int SlideDurationMs = 240;
    public const int ReducedMotionDurationMs = 150;
    public const double HoverFillOpacity = 0.08;

    public static bool UsesGeometricSlide(bool animationsEnabled) => animationsEnabled;

    public static int EffectiveAnimationDurationMs(bool animationsEnabled) =>
        animationsEnabled ? SlideDurationMs : 0;

    public static int ClampSelectedIndex(int index, int count) =>
        count <= 0 ? -1 : Math.Clamp(index, 0, count - 1);

    /// <summary>
    /// Computes the horizontal offset and dimensions of the sliding thumb for
    /// <paramref name="selectedIndex"/> given the measured widths of all segment items.
    /// </summary>
    public static SegmentedIndicatorGeometry? ComputeIndicatorGeometry(
        IReadOnlyList<double>? itemWidths,
        int selectedIndex,
        double trackHeight)
    {
        if (itemWidths is null || selectedIndex < 0 || selectedIndex >= itemWidths.Count)
        {
            return null;
        }

        double offsetX = 0.0;
        for (var i = 0; i < selectedIndex; i++)
        {
            offsetX += Math.Max(0.0, itemWidths[i]);
        }

        var width = Math.Max(0.0, itemWidths[selectedIndex]);
        var height = Math.Max(0.0, trackHeight);
        return new SegmentedIndicatorGeometry(offsetX, width, height);
    }
}
