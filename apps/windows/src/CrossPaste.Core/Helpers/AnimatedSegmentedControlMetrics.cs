using CrossPaste.FFI;

namespace CrossPaste.Core;

/// <summary>
/// Computed position and size of the sliding indicator thumb inside
/// <c>AnimatedSegmentedControl</c>.
/// </summary>
public readonly record struct SegmentedIndicatorGeometry(double OffsetX, double Width, double Height);

/// <summary>
/// Design tokens and geometry helpers mirroring Kotlin <c>AnimatedSegmentedControl.kt</c>
/// and macOS <c>AnimatedSegmentedControlMetrics</c> 1:1, backed by <c>crosspaste-ui-core</c>.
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
        CrosspasteFfiMethods.ClampSegmentedIndex(index, count <= 0 ? 0u : (uint)count);

    /// <summary>
    /// Computes the horizontal offset and dimensions of the sliding thumb for
    /// <paramref name="selectedIndex"/> given the measured widths of all segment items.
    /// </summary>
    public static SegmentedIndicatorGeometry? ComputeIndicatorGeometry(
        IReadOnlyList<double>? itemWidths,
        int selectedIndex,
        double trackHeight)
    {
        if (itemWidths is null)
        {
            return null;
        }

        var widths = itemWidths is double[] arr ? arr : itemWidths.ToArray();
        var geom = CrosspasteFfiMethods.ComputeSegmentedIndicatorGeometry(widths, selectedIndex, trackHeight);
        return geom is null
            ? null
            : new SegmentedIndicatorGeometry(geom.OffsetX, geom.Width, geom.Height);
    }
}
